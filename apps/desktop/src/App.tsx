// TruongCode workbench — TruongTemplate Codex Dark desktop shell.
//
// This component is the thin presentation shell over the T3.1 bridge in
// `contract.ts`: every backend action goes through a typed wrapper and all
// accounting, permissions, sessions and snapshots stay in Rust. State
// transitions happen in the pure reducer (`lib/workbench.ts`); this file wires
// commands, event subscriptions, resync and overlays, and renders the shared
// template shell (208px sidebar + 51px header + content viewport + slide-over
// inspector drawer) with the React 19 stack used by the other Truong apps.

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  Activity,
  AlertTriangle,
  AppWindow,
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  CheckCircle2,
  ChevronDown,
  ChevronsUpDown,
  CircleAlert,
  Clock3,
  Copy,
  FileDiff,
  Folder,
  FolderOpen,
  FolderPlus,
  Pencil,
  FolderTree,
  GitBranch,
  Globe2,
  Info,
  Library,
  ListX,
  Loader2,
  MoreHorizontal,
  PanelRight,
  Redo2,
  RotateCcw,
  Search,
  Square,
  SquareX,
  Undo2,
  Wrench,
  X,
} from 'lucide-react';
import {
  addPermissionRule,
  addPermissionRuleHere,
  answerQuestion,
  answerSecretRequest,
  applyOpencodeMcpImport,
  applyOpenCodeSettings,
  type OpenCodeSettingKey,
  bootstrap,
  reloadWorkspace,
  cancelTurn,
  cancelReceivedTurn,
  checkPermissionPending,
  checkUpdateFeed,
  closeAllBrowserTabs,
  compactNow,
  createWorktree,
  deleteCustomAgent,
  deleteCustomCommand,
  deleteCustomSkill,
  deleteMcpServer,
  deleteSession,
  discardSessionDelete,
  prepareSessionDelete,
  exportSessionJson,
  RECORDED_SESSION_EXPORT,
  saveRecordedSessionJson,
  saveSessionMarkdown,
  type SessionExportTarget,
  exportSanitizedSessionJson,
  forkSession,
  forkSessionFromMessage,
  getAppVersion,
  getComposerMenu,
  listMcpPrompts,
  closedChatOwners,
  openChatWindow,
  reopenChatWindow,
  listenChatWindowHistory,
  type ChatWindowTarget,
  getHomeOverview,
  getSessionArchives,
  getSettingsOverview,
  getSetupInfo,
  getWorktreeSettings,
  importSessionFile,
  reviewOpenCodeImport,
  confirmOpenCodeImport,
  cancelOpenCodeImport,
  installNativeUpdate,
  invokeMcpPrompt,
  listOpenInEditors,
  listMoveTargets,
  prepareSessionMove,
  discardSessionMove,
  listProjects,
  draftCheckout,
  listWorktrees,
  restoreDraftCheckout,
  listenAgentEvents,
  listenBrowserShowPanel,
  listenMcpAuthChanged,
  listenMcpCatalogChanged,
  listenQuestionEvents,
  listenSecretRequestEvents,
  listEnvSecrets,
  setEnvSecret,
  type EnvSecretInput,
  type EnvSecretsOverview,
  listenWorkspaceFilesChanged,
  listenUpdateProgress,
  loadSession,
  loadForkRelative,
  beginNewThread,
  restoreNewThreadSelection,
  listEmptySessions,
  pruneEmptySessions,
  openInEditor,
  openInTerminal,
  openSessionAnywhere,
  moveSession,
  openWorkspace,
  pendingQuestions,
  pendingSecretRequests,
  pickSessionExportPath,
  pickSessionImportPath,
  renameSession,
  changeSessionDirectory,
  type TitleTarget,
  pickWorkspaceDirectory,
  replyPermission,
  removePermissionRule,
  removePermissionRuleHere,
  retryMcpAuth,
  removeWorktree,
  revealInFileManager,
  rewindSessionToMessage,
  redoSnapshot,
  saveCustomAgent,
  saveCustomCommand,
  saveCustomSkill,
  sendPrompt,
  readUserDraft,
  approveGoal,
  type GoalApproval,
  type GoalPreview,
  type SendPromptResult,
  type QueueTarget,
  sendPromptToSession,
  setAgent,
  setAutoResume,
  setFormatOnEdit,
  setLocalArtifacts,
  setGoogleDecisions,
  setOpenaiDecisions,
  setOpenaiDecisionsHere,
  setCompatibleSkills,
  setLocalFeature,
  setSessionControl,
  setCloseToTray,
  signOutMcp,
  setCompaction,
  setGeneralModel,
  setModel,
  completeModelSetup,
  type ModelSetupReview,
  setMcpServerEnabled,
  setPermission,
  setPermissionHere,
  previewProjectApprovals,
  forgetProjectApprovals,
  setWebsearchProvider,
  setReasoningEffort,
  replaySessionArchives,
  setSessionArchived,
  setSubagentModel,
  setTitleModel,
  setWorktreeStartup,
  skipQuestion,
  skipSecretRequest,
  startMcpOAuth,
  backgroundSessionShells,
  currentSteerTurn,
  queuedSteerDelivered,
  steerActiveTurn,
  steerPrompt,
  stopSessionTurn,
  enableEditing,
  undoSnapshot,
  upsertMcpServer,
  writeSessionExport,
  type AgentEvent,
  type CommandOverrides,
  type ComposerCommand,
  type ComposerMenu,
  type ComposerSkill,
  type CustomAgentInput,
  type CustomAgentScope,
  type CustomCommandInput,
  type CustomCommandScope,
  type CustomSkillInput,
  type CustomSkillScope,
  type HomeOverview,
  type HomeSession,
  type McpAuthChangedEvent,
  type McpAuthState,
  type McpCatalogChangedEvent,
  type McpServerInput,
  type MessageDto,
  type OpenInEditor,
  type PermissionDecision,
  type PermissionRequest,
  type PendingQuestion,
  type PendingSecretRequest,
  type ProjectDto,
  type QuestionAnswerInput,
  type QuestionResolvedEvent,
  type SecretRequestResolvedEvent,
  type ReasoningEffort,
  type ReasoningVariantId,
  type SessionDto,
  type ProposedMove,
  type CompactionSettings,
  type SettingsOverview,
  type SetupInfo,
  type SteerPromptResult,
  type UpdateProgress,
  type WebsearchProviderId,
  type WorkspaceFilesChangedEvent,
  type WorkspaceSnapshot,
  type WorktreeCreateResult,
  type DraftCheckout,
  type WorktreeInfo,
  type WorktreeList,
  type WorktreeSettings,
} from './contract';
import {
  disableRemoteTailscale,
  enableRemoteTailscale,
  getRemoteStatus,
  openBrowserTab,
  openTerminalBrowserLink,
  openPreviewBrowserLink,
  readWorkspaceFile,
  readViewerSnapshot,
  readDiagnosticFile,
  regenerateRemotePin,
  startRemote,
  stopRemote,
  type RemoteStatus,
  type WorkspaceFileContent,
  type TerminalFileLink,
  type WorkspaceFileMatch,
} from './contract';
import { OpenCodeImportDialog } from './components/OpenCodeImportDialog';
import { checkedSessionImport, importTicket, matchesSessionImport, type SessionImport } from './lib/sessionImport';
import { BrandWordmark } from './components/BrandWordmark';
import { ArtifactLibrary, type ArtifactOwner } from './components/ArtifactLibrary';
import {
  DiagnosticsDialog,
  prepareWorkspaceDialogs,
  SessionJobsDialog,
  WorkerActivityDialog,
} from './components/DeferredDialogs';
import {
  checkJobCopy, chooseJobAction, interruptJobCopy, reconcileJobCopy, requestJobSnapshot,
  sameJobsOwner, sessionJobsOwner, writeJobCopy,
  type JobsAction, type SessionJobsReview,
} from './lib/sessionJobs';
import { RecordingIndicator } from './components/RecordingIndicator';
import { DiagnosticHistory } from './lib/diagnosticHistory';
import { providerReport, type ProviderReport } from './lib/providerDiagnostics';
import { PendingStop } from './lib/pendingStop';
import { acceptedSteer, activeSteer, resolveSteer, steerOwner, type ActiveSteer } from './lib/steering';
import { DirectSteers, steerChatDisplayed, steerText, type DirectSteer, type SteerRecovery } from './lib/steerRecovery';
import { SteerDelivery, type DeliveryAction, type QueueSteer } from './lib/queueSteer';
import { GoalDialog, GoalIndicator, useGoalStatus } from './components/GoalDialog';
import { goalIntent, goalTarget, sameGoalTarget, type GoalSession } from './lib/goal';
import { SideQuestionDialog } from './components/SideQuestionDialog';
import { asideTarget, sameAsideTarget, type SideQuestion } from './lib/sideQuestion';
import { WorkspaceStatsDialog } from './components/WorkspaceStatsDialog';
import type { WorkspaceStatsTarget } from './contract';
import { ContextMeter, UsageDialog } from './components/ContextMeter';
import { contextDetails } from './lib/contextUsage';
import { contextTurn, type ContextEntry } from './lib/contextHistory';
import { createDiagnosticCapture, type DiagnosticAction, type DiagnosticCapture } from './lib/diagnostics';
import { FastModeDialog } from './components/FastModeDialog';
import { WorkspaceAccessDialog } from './components/WorkspaceAccessDialog';
import {
  permissionSessionOwner, validAccessWorkspace, workspaceAccessLabel, workspaceFallback, workspaceRequestFallback,
  type WorkspaceAccess, type WorkspaceAccessTarget,
} from './lib/workspaceAccess';
import {
  applyEffortSelection,
  effortDisabledReason,
  effortOwner,
  ownsEffortSelection,
  type EffortSelection,
} from './lib/effortSelection';
import {
  applySelection,
  draftSelection,
  baseModel,
  ownsSelection,
  sameSelectionOwner,
  selectionBusy,
  selectionDisabledReason,
  type ModelSelection,
  type SelectionRequest,
} from './lib/modelSelection';
import { clearRecentModels, loadRecentModels, recordRecentModel, RECENT_MODELS_KEY } from './lib/modelRecents';
import { fastTarget, sameFastTarget, type FastChoice } from './lib/fast';
import { panelOrigin, panelTarget, releasePanelFocus, type Panel, type PanelOrigin } from './lib/panelFocus';
import { ApplicationMenu } from './components/ApplicationMenu';
import { focusHeaderAction, HeaderActions, HEADER_MENU_ID } from './components/HeaderActions';
import { BrowserPanel } from './components/BrowserHost';
import { CommandPalette } from './components/CommandPalette';
import {
  ContextMenuHost,
  getContextMenuRequest,
  hideContextMenu,
  showContextMenu,
  toContextSections,
  type ContextMenuIcon,
  type ContextMenuItem,
} from './components/ContextMenu';
import { useSettingsWindow, type SettingsWindowTab } from './lib/settingsWindow';
import { chatWindowTarget, closedWindowReceipt, noRecentWindow, sameChatWindowTarget } from './lib/chatWindow';
import { useTypeToCompose } from './lib/typeToCompose';
import { TurnActivity, useReadingKeys } from './components/TurnActivity';
import { Composer } from './components/Composer';
import type { FileMentionTarget, PrepareFileMention } from './lib/fileMention';
import { ShellComposer } from './components/ShellComposer';
import { ForkOrigin } from './components/ForkOrigin';
import { canOpenFork, FORK_DISCONNECTED, forgetFork, forkLinks, type ForkScope } from './lib/forkOrigin';
import { displayedWorkerOwner, sameWorkerOwner, workerOwner, type WorkerOwner } from './lib/workerActivity';
import { WorkerTranscript } from './components/WorkerTranscript';
import {
  sameWorkerChoice, workerFamily, workerParentId, type WorkerChoice,
} from './lib/workerTranscript';
import { DeleteSessionModal } from './components/DeleteSessionModal';
import {
  TOOL_OPT_INS, hasOptInState, scopedOptInMatches, usesDecisionWorkspaces, type ScopedOptIn, type ToolOptIn,
} from './lib/localFeatures';
import {
  adoptSourceComments, commentsForSource, loadSourceComments, replaceSourceComments,
  type SourceComment, type StoredSourceComment,
} from './lib/sourceComments';
import { useSourceCommentStorage } from './lib/sourceCommentStorage';
import {
  adoptDraftFiles, changeFileTabs, filesForBoard, loadFileTabs, putFileTabs,
  recentFileMatches, rememberFilePosition, saveFileTabs, validTabPath,
  type FilePosition, type FileTabAction, type FileTabs,
} from './lib/fileTabs';
import { diagnosticLocation, diagnosticSource, type DiagnosticTarget } from './lib/lspDiagnostic';
import type { QuickOpenScope, TabScope } from './lib/quickOpen';
import { FindBar } from './components/FindBar';
import { McpPicker } from './components/McpPicker';
import { MessageNav } from './components/MessageNav';
import { adjacentPrompt, promptRows, scrollToPrompt, type PromptCursor } from './lib/messageNav';
import { loadedLabel, loadedPromptLabel, moveTranscriptFocus, transcriptShortcuts } from './lib/transcript';
import { HomeView, type HomeProject } from './components/HomeView';
import type { PickerSearch } from './lib/modelSetup';
import { ModelPickerDialog } from './components/ModelPickerDialog';
import {
  changePreset,
  incompatiblePreset,
  presetAction,
  presetLabel,
  slotForAction,
  type ModelPreset,
  type ModelSlot,
} from './lib/modelPresets';
import { MoveSessionModal } from './components/MoveSessionModal';
import { NoticeBanner } from './components/Notice';
import { PermissionModal } from './components/PermissionModal';
import { PROJECT_MENU_ID, ProjectMenu } from './components/ProjectMenu';
import { ProjectNameDialog, type ProjectNameTarget } from './components/ProjectNameDialog';
import {
  loadProjectNames, namedProjects, PROJECT_NAMES_KEY, saveProjectName, validProjectNamePath, type ProjectNames,
} from './lib/projectNames';
import { QuickOpen } from './components/QuickOpen';
import { QuestionBanner, QuestionDock } from './components/QuestionDock';
import { SecretEditorModal } from './components/SecretEditorModal';
import { goalCommand, isPrivateCommand, isPrivatePrefix, setupCommand, sideCommand, type SetupAction } from './lib/secretCommands';
import { SecretRequestModal } from './components/SecretRequestModal';
import { QueuedFollowUps } from './components/QueuedFollowUps';
import { QuoteSelectionPopover } from './components/QuoteSelectionPopover';
import { RenameSessionModal } from './components/RenameSessionModal';
import { RewindConfirmModal } from './components/RewindConfirmModal';
import { TodoIndicator } from './components/TodoIndicator';
import { FilesPanel, FileViewer, Inspector, ReviewPanel, SettingsView, SetupView, TerminalPanel } from './components/DeferredPanels';
import { PinFolderDialog, type PinControls, type PinDialog } from './components/PinFolders';
import { movePin, type PinDestination, type PinGesture, type PinTarget } from './lib/pinOrder';
import { editPinFolders, samePin, type PinEdit, type PinFolder, type PinOwner } from './lib/pinFolders';
import { SearchView } from './components/SearchView';
import { matchesSearchMessage, searchPreferenceIds, type SearchTarget } from './lib/search';
import { SessionTabsStrip } from './components/SessionTabsStrip';
import { TabSectionDialog, type TabSectionTarget } from './components/TabSectionDialog';
import { TabSnoozeDialog, returnTime, type SnoozeChoice } from './components/TabMenu';
import {
  retainTabFailures, sidebarActivity, sidebarUnreadMarks, tabFailure, waitingTabs, type TabFailure, type WaitingOwners,
} from './lib/tabActivity';
import {
  backgroundOwner, backgroundPlan, unavailableBackground, verifyBackground, type BackgroundTab,
} from './lib/tabBackground';
import { KeyboardTabLoad, requestedTab, sameDestination, type TabDestination, type TabPick } from './lib/tabNavigation';
import { renameFromTabMenu, type TabRenameAction } from './lib/sessionTabs';
import {
  MAX_SNOOZED, reconcileSnoozes, retainSnooze, sameSnoozeTarget, snoozeTarget, snoozeUntil,
  verifySnoozeOwners, type SnoozedTab, type SnoozeTarget,
} from './lib/tabSnooze';
import type { TabSectionControls } from './components/TabSections';
import { adjacentTabDrop, applyTabMove, planTabMove, type TabGesture } from './lib/tabDrag';
import {
  TAB_SECTIONS_KEY, editTabSections, loadTabSections, orderedSectionTabs, saveTabSections,
  sectionFor, sectionOwners, selectForSection, ungroupSessions,
  type SectionEdit, type SectionSurface, type TabSection, type TabSelection,
} from './lib/tabSections';
import { indexSessionTabs, type SessionPreviewTab } from './components/SessionTabPreview';
import { SESSION_MENU_ID, SessionMenu } from './components/SessionMenu';
import { firstModelChoices } from './lib/modelSearch';
import { modelName } from './lib/modelLabel';
import { sameCompaction, validCompaction } from './lib/compactionSettings';
import type { CompactionResult } from './components/CompactionCard';
import type { SettingHit } from './lib/settingsSearch';
import { setupWorkspaceKey, type ProviderAction, type SetupDestination } from './lib/onboarding';
import { resolveTextRendering } from './lib/textRendering';
import { TerminalToggleButton } from './components/TerminalToggleButton';
import { Sidebar } from './components/Sidebar';
import { SidebarRail } from './components/SidebarRail';
import { useSidebarPeek } from './lib/sidebarPeek';
import { TopTabsBar } from './components/TopTabsBar';
import { TurnCard, type SessionChipMenu } from './components/TurnCard';
import { timelineDetail } from './lib/timelineDetail';
import { useMcpAppViews } from './lib/mcpAppViews';
import {
  WindowsCaptionButtons,
  ensureWindowStateWatcher,
  isWindowsPlatform,
} from './components/WindowControls';
import { trayPreferenceSync } from './lib/tray';
import { WorkspaceModal } from './components/WorkspaceModal';
import { WorktreeMenu } from './components/WorktreeMenu';
import { WorkspaceDock } from './components/WorkspaceDock';
import { Badge } from './components/ui';
import type { NoticeKind, TurnRequest } from './lib/ledger';
import { draftTarget, recoverRequest, type DraftAction } from './lib/requestDraft';
import {
  FORKED_TOAST,
  FORK_BUSY_MESSAGE,
  REWIND_BUSY_MESSAGE,
  REWIND_WORKSPACE_BUSY_MESSAGE,
  REWOUND_TOAST,
  forkFailureMessage,
  rewindFailureMessage,
} from './lib/messageHistory';
import {
  QUOTE_DUPLICATE_TOAST,
  QUOTE_LIMIT_TOAST,
  addMessageQuote,
  changeQuoteComment,
  composePromptWithQuotes,
  editingQuoteComment,
  hasQueueablePrompt,
  hasSendablePrompt,
  removeMessageQuote,
  type MessageQuote,
  type QuoteCommentAction,
  type QuoteDraft,
} from './lib/messageQuotes';
import { clearTranscriptSelection } from './lib/messageQuotesDom';
import {
  countDiagnostics,
  currentPermission,
  totalUsage,
  turnHasTool,
  turnSelectedCallId,
} from './lib/ledger';
import {
  describeError,
  modelDisplayName,
  pluralize,
} from './lib/format';
import {
  buildDesktopCommands,
  desktopAction,
  slashQuery,
  hasCommandControl,
  buildMcpPromptArguments,
  commandPrefill,
  directoryArgument,
  mcpPromptUsage,
} from './lib/composer';
import {
  commandOverridesForMatch,
  expandCustomCommandTemplate,
  hasCommandOverrides,
  matchCustomCommandDraft,
} from './lib/commands';
import { normalizeProjectPath, sameProjectPath, shellBreadcrumb } from './lib/projects';
import { latestProjectListing, listedOverview, type ProjectListing } from './lib/projectListing';
import {
  TabSectionHistory, saveSectionLayout, sectionVersions, type SectionDirection, type SectionScope,
} from './lib/tabSectionHistory';
import { normalizeWebsearchProvider, websearchProviderLabel } from './lib/websearch';
import {
  CLOSED_WORKSPACE_DOCK,
  WORKSPACE_DOCK_OVERLAY_BREAKPOINT,
  adoptDraftDock,
  chatDockOwner,
  closeWorkspaceDock,
  closeWorkspaceDockTab,
  closeWorkspaceDockTabs,
  dockTabOpen,
  dockToggleLabel,
  dockTriggerLabel,
  initialWorkspaceDockState,
  openWorkspaceDockTab,
  readChatDocks,
  recordChatDock,
  restoreChatDock,
  setWorkspaceDockExpanded,
  toggleWorkspaceDock,
  writeChatDocks,
  writeWorkspaceDockTab,
  type ChatDock,
  type WorkspaceDockState,
  type WorkspaceDockTab,
} from './lib/workspaceDock';
import {
  createWorkspaceWatchScheduler,
  parseWorkspaceFilesChangedEvent,
  matchWorkspaceChange,
  workspacePathMatches,
  workspaceWatchTargets,
  type WorkspaceWatchMatch,
  type WorkspaceWatchScheduler,
} from './lib/workspaceWatch';
import { homeSessionToDto } from './lib/home';
import { projectActivity, verifyHomeRead } from './lib/homeUnread';
import {
  collectSidebarProjects,
  effectiveSidebarScope,
  resolveSidebarSessionTarget,
  type SidebarScopeMode,
} from './lib/sidebarProjects';
import { adjacentSessionId, fallbackSessionId, sessionSubtreeIds, sessionTitle, validateSessionTitle } from './lib/sessions';
import {
  copyableSessionTitle, normalizeSessionId, sessionLinkLabel, sessionLinkTitle, sessionMentionDirectory,
} from './lib/sessionMentions';
import {
  destination,
  initialNavigation,
  pruneNavigation,
  traverse,
  visit,
  type Direction,
  type NavigationHistory,
  type Place,
} from './lib/navigationHistory';
import { paletteCommands, type PaletteCommandId, type PaletteMode } from './lib/palette';
import type { PaletteInventory } from './lib/paletteProject';
import { quickScopeRows } from './lib/quickSwitch';
import { closedSearchRows, sameClosedHit, type ClosedHit, type ClosedSearch } from './lib/closedTabs';
import {
  CLOSED_TAB_AGE, availableClosedTabs, checkingClosedTabs, closedOwner, closedWorkspaceId, closedWorkspacePaths, loadClosedTabs,
  matchesRestoredSnapshot, missingClosedTabs, parseClosedOwners, resolveClosedLookup, restoredOwner, retainClosedLookup,
  retainedClosedTabs, saveClosedTabs, type ClosedLookup, type ClosedTab,
} from './lib/closedTabHistory';
import { PendingReply, type ReplyProgress } from './lib/pendingReply';
import { ownsQuestionForm, QuestionDrafts, questionForDisplay, type QuestionForm } from './lib/questionDrafts';
import {
  applyQuestionResolved,
  checkedQuestionQueue,
  initialQuestionsState,
  isNewQuestionArrival,
  isPendingQuestionPayload,
  isQuestionResolvedPayload,
  reconcileQuestions,
  sameQuestionRequest,
  upsertPendingQuestion,
  type QuestionsState,
} from './lib/questions';
import {
  applySecretRequestResolved,
  checkedSecretQueue,
  initialSecretRequestsState,
  isPendingSecretRequestPayload,
  isSecretRequestResolvedPayload,
  isSecretScope,
  reconcileSecretRequests,
  sameSecretRequest,
  upsertPendingSecretRequest,
  type SecretRequestsState,
} from './lib/secretPrompt';
import {
  matchesSecretReceipt, nextSecretReview, sameSecretOwner, type SecretChoice, type SecretReview,
  type SecretSubmitResult,
} from './lib/secretPromptReview';
import { AttachmentFindKeymap } from './components/AttachmentFind';
import { stepFindIndex } from './lib/find';
import { createTranscriptScanner, type FindOverlayRect, type FindPreview } from './lib/findDom';
import {
  HARD_MAX_OPEN_TABS,
  MAX_CLOSED_TABS,
  activateTab,
  closeAllTabs,
  closeOtherTabs,
  closeTabRecord,
  cycleTab,
  duplicateTab as duplicateTabModel,
  excludeSessionTabs,
  pruneTabs,
  reopenTab as reopenTabModel,
  runningSessionIdsForTabs,
  syncTabsWithSession,
  type AutoTabOptions,
  type OpenTab,
} from './lib/tabs';
import {
  generalModelLabel,
  reviewedModelGroup,
  type ModelGroupReview,
  permissionEffectLabel,
  permissionWorkspaceMatches,
  canChangePermission,
  confirmsPermission,
  hasPermissionRevision,
  permissionRevision,
  type PermissionChange,
  permissionLabel,
  subagentModelLabel,
  titleModelLabel,
  validateGeneralModel,
  validateSubagentModel,
  type SettingsTabId,
} from './lib/settings';
import { movedFamily, type MoveReview } from './lib/moveReview';
import { permissionActionLabel } from './lib/permission';
import type { ProjectApprovalControls } from './lib/projectApprovals';
import {
  ACCEPT_ALL_IN_CHAT_TOAST,
  NEW_CHAT_ACCESS_KEY,
  adoptNewChatAccessMode,
  accessModeLabel,
  defaultAccessMode,
  effectiveAccessMode,
  loadAccessModes,
  permissionAutoApproved,
  requiresOneTimeConsent,
  rootSessionIdFor,
  saveAccessModes,
  sessionReview,
  setChatAccessMode,
  type AccessMode,
} from './lib/accessMode';
import {
  createAutoAcceptController,
  type AutoAcceptController,
} from './lib/permissionAutoAccept';
import { agentDisplayName, nextAgentId } from './lib/agents';
import {
  ensureNotificationPermission,
  sendDesktopNotification,
} from './lib/nativeNotify';
import {
  isErrorStopReason,
  shouldSendDesktopNotification,
  type DesktopNotificationKind,
  type NotificationContext,
} from './lib/notifications';
import { playSoundForPreferences, soundEnabled } from './lib/sounds';
import {
  ZOOM_OPTIONS,
  applyPreferencesToDocument,
  currentPreferences,
  loadPreferences,
  PREFS_STORAGE_KEY,
  saveArchiveTabs,
  saveBackgroundTabs,
  refreshPreferenceEdit,
  savePreferenceEdit,
  saveShortcutEdit,
  storedAutoAccept,
  type SaveShortcuts,
  setProviderModelsVisible,
  toggleFavouriteModel,
  type UiPreferences,
} from './lib/preferences';
import {
  clearDraftEntry,
  clearSessionDrafts,
  MAX_DRAFT_LENGTH,
  draftForSessionId,
  draftStorageKey,
  historyStep,
  loadDrafts,
  loadPromptHistory,
  recordPrompt,
  replaceSavedDraft,
  saveDrafts,
  savePromptHistory,
  setDraftEntry,
  type DraftMap,
  type HistoryDirection,
} from './lib/drafts';
import {
  buildInboxModel,
  cycleUnseenId,
  resolveInboxWaitingSignals,
  unseenIdsOf,
  type InboxInput,
} from './lib/inbox';
import {
  isNewThreadStarted,
  newThreadBaselineModel,
  newThreadChoiceFlags,
  type NewThreadDraftInput,
} from './lib/newThreadDraft';
import { DraftRecovery } from './components/DraftRecovery';
import {
  draftAt,
  loadWorkspaceDrafts,
  WORKSPACE_DRAFTS_KEY,
  migrateWorkspaceDrafts,
  patchDraft,
  projectPending,
  saveWorkspaceDrafts,
  withoutPending,
  type DraftBook,
  type DraftContent,
  type DraftChoice,
  type WorkspaceDraft,
} from './lib/workspaceDrafts';
import {
  draftSessionIdsFromDrafts,
  filterHiddenEmptySessions,
  hiddenEmptySessionIds,
  pruneKeepIds,
  queuedSessionIds,
  withoutRemovedSessions,
} from './lib/emptySessions';
import {
  MAX_QUEUE_ITEMS,
  NEW_THREAD_QUEUE_KEY,
  classifySteerFailure,
  clearQueuedPrompts,
  displayedQueueTarget,
  enqueuePrompt,
  hiddenQueueTarget,
  queueTarget,
  sameQueueTarget,
  canSteerQueued,
  matchesSavedQueues,
  loadQueueStore,
  migrateNewThreadQueue,
  moveQueuedPrompt,
  queueForSession,
  queueStorageKey,
  removeQueuedPrompt,
  restoreQueuedPrompt,
  saveQueueStore,
  shouldAutoDrainFollowUp,
  updateQueuedPrompt,
  type QueueDirection,
  type QueueStore,
  type QueuedPrompt,
} from './lib/followups';
import { ArchiveSync, mergeSessionArchives } from './lib/archive';
import {
  ARCHIVE_TOAST_MS, ArchiveHistory, restoredArchiveTabs, type ArchiveBatch,
} from './lib/archiveHistory';
import type { SessionActionId } from './lib/sessionActions';
import { sessionMenuRow, type SessionMenuTarget } from './lib/sessionMenu';
import {
  ATTACHMENT_ERRORS,
  IMAGE_ERRORS,
  MAX_ATTACHMENT_COUNT,
  attachmentInputs,
  isPendingImage,
  isPendingContext,
  isPendingRecording,
  sameComposerOrigin,
  type PendingAttachment,
} from './lib/attachments';
import {
  attachmentPrompt, plainAttachments, removeAttachmentMentions, restoreMarks, saveMarks,
  type MediaChange, type SavedMarks,
} from './lib/attachmentMentions';
import {
  changedInputs, composerEmpty, keepRejectedDraft, ownsRejectedDraft, rejectedDraft, sameSubmission,
  type AttachmentRead, type RejectedDraft,
} from './lib/sendRecovery';
import { reviewMedia, stagedMedia } from './lib/inputMedia';
import { recordingProofs } from './lib/recordings';
import { mcpCatalogRefresh } from './lib/mcpCatalog';
import { bindMcpDraft, checkedMcpResult, McpDrafts, resolveMcpDraft } from './lib/mcpDraft';
import type { DirectSubmit, QueueIntent } from './lib/composerKeys';
import { ComposerScroll } from './lib/composerScroll';
import {
  defaultSessionExportPath,
  exportOwner,
  hasVisibleRecording,
  sessionExportSavedToast,
  withSessionExport,
  sessionImportSuccessToast,
} from './lib/sessionExport';
import {
  excludeSessionOverlay,
  filterVisibleSessions,
  forgetSessions,
  isSessionArchived,
  isSessionHidden,
  isSessionMuted,
  isSessionPinned,
  isSessionSilenced,
  isSessionUnread,
  loadSessionState,
  readSessionState,
  saveHomeRead,
  markSessionRead,
  markSessionUnread,
  SESSION_STATE_STORAGE_KEY,
  adoptPinLayout,
  saveSessionUpdate,
  withPinFolders,
  withPinOrder,
  shouldMarkUnreadOnTurnFinish,
  toggleHidden,
  toggleMuted,
  togglePinned,
  toggleUnread,
  type SessionUiState,
} from './lib/sessionState';
import { MOVE_BUSY_HINT, moveSuccessToast } from './lib/moveSession';
import {
  DELETE_UNDO_LABEL,
  SESSION_DELETED_TOAST,
  createPendingDeleteController,
  deletionReview,
  deletionStillCurrent,
  type PendingDeleteController,
  type PendingDeleteEntry,
} from './lib/pendingDelete';
import { copyToClipboard } from './lib/clipboard';
import {
  projectMenuSections,
  projectSwitcherMenuSections,
  tabMenuSections,
  type ContextMenuPoint,
} from './lib/contextMenu';
import { composerFallback, pointFromElement } from './lib/fieldEdit';
import { subscribeToasts } from './lib/toastBus';
import { watchToastPlacement } from './lib/toastPlacement';
import { isTauri, openExternalUrl } from './lib/tauri';
import type { FileNavigation } from './lib/fileNavigation';
import { matchesTimelineFile, type ToolChangeRequest } from './lib/toolChange';
import type { FilesReviewRequest } from './lib/reviewFile';
import type { ReviewFileMemory } from './lib/reviewFileMemory';
import { reviewQuoteTarget, type ReviewCommentRequest } from './lib/reviewCommentReveal';
import type { FilesReviewTarget } from './contract';
import { normalizeBrowserUrl } from './lib/browser';
import { isTerminalFocusTarget, terminalChat } from './lib/terminal';
import type { TerminalLocation } from './lib/terminalLinks';
import { publicTerminalAddress, terminalBrowserDestination, type TerminalWebLink } from './lib/browserTerminalLink';
import type { TerminalLeaderConfig } from './lib/terminalLeader';
import {
  FALLBACK_OPEN_IN_EDITORS,
  OPEN_IN_INVALID_EDITOR_TOAST,
  openInFailureToast,
  isExternalTerminal,
  platformKind,
  revealFailureToast,
  selectionNotice,
  revealLabel,
} from './lib/openIn';
import {
  providerLabel,
  shortcutAria,
  shortcutHints,
  shortcutTitle,
  workspaceBasename,
  type AppView,
} from './lib/view';
import {
  chordFromEvent,
  defaultSwallowChords,
  effectiveKeymap,
  fixedTabIndex,
  type EffectiveKeymap,
  fixedZoomStep,
  formatChord,
  matchesFixedFindNext,
  matchesFixedFindPrevious,
  matchesFixedReloadSwallow,
  matchesFixedStopTurn,
  matchesClosedSearch,
  resolveKeymapAction,
  type KeymapActionId,
} from './lib/keymap';
import { useShortcutSequence } from './components/ShortcutSequence';
import {
  composerWorktreeControl,
  worktreeBaseOptions,
  worktreeSettingsMatch,
  worktreesForWorkspace,
  type WorktreePickerTarget,
  worktreeCreatedToast,
  worktreeNameFromPath,
  worktreeStartupFailed,
  type WorktreeStartupReport,
} from './lib/worktrees';
import {
  CHECKOUT_CHOICES_KEY, changedDraftCheckout, checkoutChoices, checkoutRoot, recallCheckout,
  sameCheckout, saveCheckoutChoice, validCheckout, checkoutMode, type CheckoutMode, type CheckoutChoice,
} from './lib/worktreeChoice';
import {
  canCheckForUpdates,
  canInstallUpdate,
  confirmedVersion,
  initialUpdateState,
  isUpdateInFlight,
  updateErrorMessage,
  updateReducer,
  type UpdateState,
} from './lib/update';
import {
  adoptSentSession,
  matchesFirstSend,
  applyAgentEvent,
  beginOptimisticTurn,
  beginSteerTurn,
  commandFailed,
  dismissAlert,
  dismissLedgerNotice,
  dismissPermission,
  initialState,
  markSessionRunning,
  hiddenHandoffBoard,
  markHiddenAutoResumeRunning,
  nextReasoningVariant,
  pushAlert,
  rollbackOptimisticTurn,
  runningSessionIdsOf,
  selectTool,
  selectedTool,
  setCancelling,
  setMode,
  stateFromSessionDetail,
  stateFromSnapshot,
  streamingLabel,
  type WorkbenchState,
} from './lib/workbench';
import { mergeHandoffTurns } from './lib/sessionControl';
import { keepAdmittedTurns } from './lib/sessionHandoff';
import {
  backgroundTurnNotice,
  isTransientSwitchError,
  mergeLiveTurns,
  overlayLiveSessionExtras,
  runningSessionIdFor,
  sameWorkspaceRunningIdsFor,
  sessionWorkspaceDiffersFrom,
} from './lib/backgroundSessions';
import {
  STOP_ALREADY_FINISHED_ALERT,
  isStopAlreadyFinished,
  reconcileStoppingSessions,
  stopTurnFailureMessage,
  withStoppingSession,
  withoutStoppingSession,
} from './lib/sessionStop';
import { foregroundShells, sameShellTarget, type ShellTarget } from './lib/backgroundShells';
import {
  DeltaCoalescer,
  applyDeltaBatch,
  isDeltaEvent,
  type DeltaEvent,
} from './lib/streamCoalescer';

function streamDocumentHidden(): boolean {
  return typeof document !== 'undefined' && (document.visibilityState === 'hidden' || document.hidden === true);
}

type Phase = 'loading' | 'setup' | 'ready';
type ToastKind = NoticeKind;

interface ToastAction {
  terminalLink?: { anchor: HTMLElement; current: () => boolean };
  queueReview?: true;
  windowUndo?: boolean;
  archive?: boolean;
  label: string;
  onClick: () => void;
  /** Accessible name when the visible label is short (e.g. Undo). */
  ariaLabel?: string;
}

interface Toast {
  id: number;
  kind: ToastKind;
  text: string;
  /** T31: optional inline action (Undo on the session-deleted toast). */
  action?: ToastAction;
  modelSwitch?: boolean;
}

interface FirstSend {
  workspace: string;
  known: ReadonlySet<string>;
  handoffs?: Set<string>;
  mode?: AccessMode;
  replaced: boolean;
  parked?: WorkspaceDraft;
  early: AgentEvent[];
  needsSync: boolean;
}

interface ComposerSecret {
  workspace: string;
  name: string;
  overview: EnvSecretsOverview | null;
}

interface AppState {
  phase: Phase;
  view: AppView;
  board: WorkbenchState;
  /** The host queue and the exact request presented by the current chat. */
  questions: QuestionsState;
  displayedQuestion: PendingQuestion | null;
  /** T111: pending masked secret requests + save/skip status (the value lives in the modal). */
  secretRequests: SecretRequestsState;
  secretReview: SecretReview | null;
  /** The value is owned exclusively by the masked editor. */
  secretEditor: ComposerSecret | null;
  setupFromComposer: boolean;
  startupError: string;
  /** Re-opened onboarding from Settings while the runtime is already ready. */
  setupReconfigure: boolean;
  setupDestination?: SetupDestination;
  setupReturn?: { target: SetupDestination; interrupted: boolean };
  draft: string;
  shellMode: boolean;
  shellDenial?: string;
  /** A price confirmation or a single direct send. Never written to drafts or preferences. */
  fast: FastChoice | null;
  /** Prompt-history cursor: null = in-progress draft, 0 = newest sent prompt (T18). */
  historyCursor: number | null;
  /** Composer text saved when history browsing started (restored after newest). */
  historyDraft: string;
  /**
   * Staged files and local folder listings. In-memory only: never written to
   * localStorage and never restored after a reload. Cleared on a successful
   * send or when the active session changes; restored when `send_prompt`
   * rejects (mirroring the text draft).
   */
  pendingAttachments: PendingAttachment[];
  attachmentRead: symbol | null;
  composerOwner: number;
  composerRevision: number;
  /** One complete failed submission, held in this window only. */
  rejected: RejectedDraft | null;
  /**
   * T63: optimistic turn whose `send_prompt` request (carrying attachments) is
   * still in flight. The turn card shows `Sending image…` until the host
   * accepts the payload (or first token/turn events arrive); cleared in the
   * send's `finally`, so a rejected send falls back to its restored draft.
   */
  sendingTurnId: string | null;
  /**
   * T46: quoted passages attached to the composer. In-memory only (like
   * `pendingAttachments`): cleared on a session switch and after a successful
   * send/queue, restored when a send fails. Drafts persist the raw text only.
   */
  quotes: readonly MessageQuote[];
  /** Bumped only on real history recall/restore so typing never moves the caret. */
  historyNavSignal: number;
  focusSignal: number;
  /** A navigation pulse for the session title must never reach a remounted editor. */
  browseEntry?: { signal: number; sessionId: string; ticket: number | null; source: WeakRef<Element> | null };
  /** Monotonic signal from mod+shift+f / Home search: focus the Search input. */
  searchFocusSignal: number;
  /** Initial query handed to the Search sessions view (from Home's field). */
  searchInitialQuery: string;
  searchInitialWorkspace: string;
  /** Cross-workspace Home overview (projects + recent top-level sessions). */
  overview: HomeOverview | null;
  overviewLoading: boolean;
  overviewError: string | null;
  /** T62: sidebar session scope choice (`auto` → All when >1 project, else current). */
  sessionScopeMode: SidebarScopeMode;
  /**
   * T71: ids of abandoned empty sessions reported by `list_empty_sessions`
   * (top-level, childless, untitled, zero messages). Hidden from the rail /
   * Home / Search / palette unless active, running, pinned or holding a draft.
   */
  emptySessionIds: string[];
  /**
   * T71: model the currently displayed ephemeral new-thread draft started
   * from (null when a real session is displayed); drives the "model changed"
   * draft-row rule. The persisted intent record carries its own baseline so a
   * model-only draft survives a reload.
   */
  newThreadBaselineModelId: string | null;
  /** Absent inherits the project/global default. 'default' is an explicit choice. */
  draftEffort?: ReasoningVariantId;
  /** Settings → Permissions / MCP overview (T6.3). */
  settingsOverview: SettingsOverview | null;
  settingsLoading: boolean;
  settingsError: string | null;
  /** Action whose permission change is in flight (null when idle). */
  permissionPending: string | null;
  permissionVisit: number;
  requirePermissionRevision: boolean;
  permissionError: string | null;
  /** Scope of the latest overview read, including project summary limits. */
  settingsWorkspace: string | null;
  /** An exact Settings visit owns the picker and the subsequent read. */
  openCodeImport: symbol | null;
  compactionPending: boolean;
  /** Title-generation model change in flight + inline error (T19). */
  titleModelPending: boolean;
  titleModelError: string | null;
  /** T90: background-shell auto-resume preference change in flight + inline error. */
  autoResumePending: boolean;
  formatPending: boolean;
  artifactsPending: boolean;
  toolOptInPending: boolean;
  requireDecisionWorkspace: boolean;
  decisionsError: string | null;
  googleDecisionsError: string | null;
  localFeatureError: string | null;
  compatibleSkillsError: string | null;
  sessionControlError: string | null;
  artifactsError: string | null;
  autoResumeError: string | null;
  /** T116: default web-search provider change in flight + inline error. */
  websearchProviderPending: boolean;
  websearchProviderError: string | null;
  /** Subagent (Explore) model change in flight + inline error (T41). */
  subagentModelPending: boolean;
  subagentModelError: string | null;
  /** General subagent model change in flight + inline error (T47). */
  generalModelPending: boolean;
  generalModelError: string | null;
  /** Persisted UI preferences (T9): spellcheck, auto-accept fallback, appearance, hidden models. */
  preferences: UiPreferences;
  /**
   * T60: per-chat access modes (sessionId → Ask/Accept edits/Accept all),
   * persisted separately from preferences; the new-thread bucket is `'new'`.
   */
  accessModes: Record<string, AccessMode>;
  /** Volatile fallback and pending confirmation. Neither is a saved preference. */
  workspaceAccess: WorkspaceAccess | null;
  workspaceAccessDialog: WorkspaceAccessTarget | null;
  /** Local session UI overlay (T20): pinned + archived ids, persisted in localStorage. */
  sessionUi: SessionUiState;
  /** Settings → Providers: live setup info (connected vs available providers). */
  settingsSetup: SetupInfo | null;
  settingsSetupLoading: boolean;
  settingsSetupError: string | null;
  /** Settings → Projects: add-project picker/open state + inline error. */
  settingsProjectAdding: boolean;
  settingsProjectError: string | null;
  /** OS notification permission as last observed/requested (T10). */
  notificationsPermission: 'unknown' | 'granted' | 'denied' | 'unsupported';
  /** Settings → Server: opt-in remote control server status (T14). */
  remoteStatus: RemoteStatus | null;
  remoteLoading: boolean;
  remoteError: string | null;
  remoteBusy: boolean;
  /** App-wide command palette (⌘K / ⇧⌘P; Ctrl+K / Ctrl+Shift+P elsewhere). */
  paletteOpen: boolean;
  paletteReference?: { anchor: HTMLElement | null; phase: 'menu' | 'launch' };
  /** Captured when the menu opens. Never redirect an old action to another chat. */
  chatWindowOrigin: ChatWindowTarget | null;
  openingChatWindow: ChatWindowTarget | null;
  reopeningWindow: boolean;
  paletteMode: PaletteMode;
  /** Rename session dialog (Ctrl+R, palette, `/rename`). */
  renameOpen: boolean;
  renameTarget: TitleTarget | null;
  renameSuggest: boolean;
  renameBusy: boolean;
  renameError: string | null;
  /** Host slash commands + workspace files for the composer popups. */
  composerMenu: ComposerMenu | null;
  mcpBinding: ReturnType<typeof bindMcpDraft>;
  /** Recent projects from session history for the shared project switcher. */
  projects: ProjectDto[];
  projectNames: ProjectNames;
  projectNameTarget: ProjectNameTarget | null;
  /** Trigger element of the open recent-project menu (null when closed). */
  projectMenuAnchor: HTMLElement | null;
  /** T37: worktrees of the active Git repository (null before load / non-git). */
  worktrees: WorktreeList | null;
  worktreesLoading: boolean;
  /** Load error; `Not a git repository.` is rendered as the quiet non-git state. */
  worktreesError: string | null;
  /** Trigger element of the open new-thread worktree picker (null when closed). */
  worktreeMenuAnchor: HTMLElement | null;
  worktreeMenuTarget: WorktreePickerTarget;
  checkoutOffer?: CheckoutChoice;
  /** Busy worktree action: `create`, `remove:<path>` (null when idle). */
  worktreeBusy: string | null;
  worktreeCreateError: string | null;
  worktreeActionError: string | null;
  /** Settings → Worktrees: worktree path awaiting remove confirmation. */
  worktreeConfirmPath: string | null;
  /** T48: project-level worktree settings (startup script) for the active repo. */
  worktreeSettings: WorktreeSettings | null;
  worktreeSettingsLoading: boolean;
  worktreeSettingsError: string | null;
  worktreeSettingsSaving: boolean;
  worktreeSettingsSaveError: string | null;
  /** T48: latest startup run, shown inline in Settings → Worktrees. */
  worktreeStartupReport: WorktreeStartupReport | null;
  /** Searchable model picker dialog (T18): composer button, ⌘' or palette. */
  modelPickerOpen: boolean;
  modelPickerRestore?: PickerSearch;
  /** Active Settings tab (controlled by App so the picker can deep-link Models/Providers). */
  settingsTab: SettingsTabId;
  settingsReveal?: SettingHit;
  /** True while `compact_now` is summarizing the active session. */
  compacting: boolean;
  /**
   * T72: the single right-hand Workspace dock (Files / Review / Browser /
   * Inspector tabs). Replaces the old independent files/browser/review/
   * inspector open flags; `tab` is remembered while closed so the dock toggle
   * can reopen it. `expanded` is the T61 Review full-width state.
   */
  workspaceDock: WorkspaceDockState;
  planJump?: {
    owner: number;
    tab: string | null;
    anchor: HTMLElement | null;
    reveal: (node: HTMLElement) => void;
  };
  chatDocks: ChatDock[];
  /** T72: changed-file count for the Review dock tab badge (null = unknown/empty). */
  reviewChangedFiles: number | null;
  /** T30: read-only session-wide Review + its refresh trigger. */
  reviewRefreshKey: number;
  /** Transient tool navigation belongs only to the originating conversation. */
  reviewChange?: ToolChangeRequest & { tab: string | null; owner: number; anchor: HTMLElement };
  reviewFile?: FilesReviewRequest & {
    tab: string | null; owner: number; agent: string; returnTo: HTMLElement;
  };
  narrow: boolean;
  workspaceOpen: boolean;
  workspaceBusy: boolean;
  workspaceError: string | null;
  update: UpdateState;
  appVersion: string | null;
  pendingSessionId: string | null;
  /** One in-flight model or primary agent choice, including draft restoration. */
  selection: ModelSelection | null;
  /** Invalidate rendered callbacks even on a switch away and back to the same chat. */
  selectionRevision: number;
  /** The object identity distinguishes consecutive requests for the same chat. */
  switchingEffort: EffortSelection | null;
  /** Session row action menu (Rename / Fork / Delete) + its anchor (T6.2).
   *  T27: `point` places the same menu at a right-click pointer; `session` /
   *  `workspacePath` carry a Home/Search row's cross-workspace identity. */
  sessionMenu: SessionMenuTarget & {
    anchor: HTMLElement;
    point?: ContextMenuPoint;
    sectionWorkspace?: string;
    displayWorkspace: string;
    pinned: boolean;
    pinOwner?: PinOwner;
    pinMove?: PinGesture;
  } | null;
  /** Target of the destructive delete confirmation (T6.2). */
  deleteTarget: {
    id: string;
    title: string;
    review: PendingDeleteEntry['review'];
    reviewId: string | null;
  } | null;
  deleting: boolean;
  deleteError: string | null;
  /** T31: session tree hidden while its 8 s Undo window is open (not persisted). */
  pendingDelete: PendingDeleteEntry | null;
  /** Explicitly enabling editing in the displayed Plan session. */
  enablingEditing: boolean;
  undoing: boolean;
  /** T58: redo snapshot in flight. */
  redoing: boolean;
  /** Exact owner of the active picker, consent review or approved import. */
  importing: SessionImport | null;
  resyncing: boolean;
  keepPromptFocus?: boolean;
  /** T36: message fork in flight (the selected message id), null when idle. */
  forkingMessageId: string | null;
  /** T78: sessions with a targeted background Stop in flight ("Stopping…"). */
  stoppingSessionIds: string[];
  /** Current window's verified failed unread turns, bounded by open tabs. */
  tabFailures: readonly TabFailure[];
  backgroundTabs: readonly BackgroundTab[];
  /** T36: turn waiting for the rewind confirmation modal (null when closed). */
  rewindTarget: { sessionId: string; messageId: string } | null;
  rewinding: boolean;
  rewindError: string | null;
  /** T89: session whose Move to workspace… dialog is open (null when closed). */
  moveTarget: { sessionId: string; title: string; proposal?: ProposedMove } | null;
  /** T89: move_session IPC in flight. */
  moving: boolean;
  /** T89: last move host failure, shown inline in the dialog. */
  moveError: string | null;
  /** T89: target project/session to reveal in the sidebar after a move. */
  sidebarReveal: { path: string; sessionId: string; nonce: number } | null;
  toasts: Toast[];
  followLatest: boolean;
  showJump: boolean;
  /** Newest last. Older launches need verified metadata to become available. */
  closedTabs: ClosedTab[];
  closedWorkspaceIds: ReadonlyMap<string, string | null>;
  closedMetadataReady: boolean;
  closedLookup: ClosedLookup | null;
  tabSections: TabSection[];
  tabSelection: TabSelection | null;
  tabSectionDialog: TabSectionTarget | null;
  pinFolderDialog: PinDialog | null;
  snoozeDialog: { target: SnoozeTarget | null; anchor: HTMLElement | null } | null;
  navigation: NavigationHistory;
  navigating: boolean;
  mcpPickerOpen: boolean;
  messageNavSession: string | null;
  artifactLibrary: ArtifactOwner | null;
  workerActivity: { owner: WorkerOwner; anchor: HTMLElement; revision: number } | null;
  sessionJobs: SessionJobsReview | null;
  diagnostics: { action: DiagnosticAction; capture: DiagnosticCapture; replay: boolean } | null;
  usageSession: string | null;
  sideQuestion: SideQuestion | null;
  goalSession: GoalSession | null;
  goalRevision: number;
  workspaceStats: {
    target: WorkspaceStatsTarget;
    generation: number;
    tab: string | null;
    anchor: HTMLElement | null;
  } | null;
  messageNavAnnouncement: { sessionId: string; turnId?: string; text: string } | null;
  /** T17 in-session find (⌘F): query, active match, total + overlay rectangles. */
  findOpen: boolean;
  findQuery: string;
  /** One-shot address from a verified full-text search result. */
  findMessage?: string;
  findIndex: number;
  findTotal: number;
  findRects: FindOverlayRect[];
  findPreviewRows: FindPreview[];
  /** T28 integrated terminal panel visibility (shells persist while hidden). */
  terminalOpen: boolean;
  /** T32 installed open-in editors (`system` fallback until the host answers). */
  openInEditors: OpenInEditor[];
  /** T17 Quick Open file picker (⌘P). */
  quickOpenOpen: boolean;
  quickOpenScope: QuickOpenScope;
  /** T17 read-only workspace file viewer (opened from Quick Open). */
  fileViewerOpen: boolean;
  fileViewerPath: string;
  fileViewerLine?: number;
  fileViewerColumn?: number;
  fileViewerDiagnosticWorkspace?: string;
  fileViewerEndLine?: number;
  /** One local Markdown jump, never part of persisted file tabs or scroll positions. */
  fileViewerHeading?: {
    heading: string;
    tabs: FileTabs;
    tab: string | null;
    owner: number;
    watch: number;
    file: WorkspaceFileContent | null;
  };
  fileTabs: FileTabs[];
  sourceComments: StoredSourceComment[];
  fileViewerFile: WorkspaceFileContent | null;
  fileViewerLoading: boolean;
  fileViewerError: string | null;
  /**
   * T105: the latest App-debounced filesystem-watch match for the open
   * FileViewer. `seq` only ever increases; the viewer ignores the value it
   * mounted with. `kind` is a coarse hint confirmed by `workspace_file_stat`.
   */
  fileViewerWatch: { seq: number; kind: WorkspaceWatchMatch };
  /** T105: bumped (debounced) when the Files tab is open and the workspace changed. */
  filesWatchTick: number;
  /** T105: bumped (debounced) when Quick Open is open and the workspace changed. */
  quickOpenWatchTick: number;
  /** T105: bumped (debounced) when the palette is open and the workspace changed. */
  paletteWatchTick: number;
}

const nativeMacTitlebar =
  typeof navigator !== 'undefined' && /Mac/.test(navigator.platform);
const windowsCaption = isTauri() && !nativeMacTitlebar && isWindowsPlatform();

const NO_SESSION_IDS: string[] = [];

const TOAST_ICONS: Record<ToastKind, typeof Info> = {
  info: Info,
  success: CheckCircle2,
  warning: AlertTriangle,
  error: CircleAlert,
};

/** T27: icons for the tab and project right-click menus (existing lucide set). */
const TAB_MENU_ICONS: Record<string, ContextMenuIcon> = {
  'tab-stop': Square,
  'tab-open': AppWindow,
  'tab-duplicate': Copy,
  'tab-close': X,
  'tab-close-others': ListX,
  'tab-close-all': SquareX,
  'tab-reopen': RotateCcw,
  'tab-closed-search': Search,
  'tab-session-actions': MoreHorizontal,
};
const PROJECT_MENU_ICONS: Record<string, ContextMenuIcon> = {
  'project-open': FolderOpen,
  'project-name': Pencil,
  'project-search': Search,
  'project-read': CheckCircle2,
  'project-switch': ChevronsUpDown,
  'project-copy-path': Copy,
  'project-reveal': FolderOpen,
};

/** Stable empty `@` file list while the composer menu is loading. */
const NO_FILES: readonly string[] = [];
/** Stable empty skill list so the composer prop identity never churns. */
const NO_SKILLS: readonly ComposerSkill[] = [];

/** Stable empty session list while the Home overview is loading. */
const NO_SESSIONS: readonly HomeSession[] = [];

/**
 * T66: root sessions currently waiting on a permission (approval) or question.
 * Both queues belong to this window's displayed board / running turn; a
 * subagent child is attributed to its root thread, and a child of another
 * workspace's running turn (not in the displayed board, T64) to the running
 * root. Other workspaces' requests are not observable and are not invented.
 */
function inboxWaitingSignalsFor(
  state: Pick<AppState, 'board' | 'questions' | 'secretRequests'>,
): ReturnType<typeof resolveInboxWaitingSignals> {
  const board = state.board;
  return resolveInboxWaitingSignals({
    sessions: board.sessions,
    runningSessionId: runningSessionIdFor(board),
    runningSessionIds: runningSessionIdsOf(board),
    sources: waitingSourcesFor(state),
  });
}

function waitingSourcesFor(state: Pick<AppState, 'board' | 'questions' | 'secretRequests'>) {
  return [
    ...state.board.permissions.map((request) => ({
      key: 'p:' + request.id,
      sessionId: request.session_id,
      kind: 'approval' as const,
    })),
    ...state.questions.pending.map((question) => ({
      key: 'q:' + question.id,
      sessionId: question.session_id,
      kind: 'question' as const,
    })),
    // T111: a masked secret prompt blocks the turn just like a question; the
    // Inbox "needs you" indicator treats it as input needed.
    ...state.secretRequests.pending.map((request) => ({
      key: 's:' + request.id,
      sessionId: request.session_id,
      kind: 'question' as const,
    })),
  ];
}

/**
 * T66: one snapshot of the Inbox inputs, shared by the sidebar model, the
 * palette's unseen availability and the unseen key handler so all three agree.
 */
function inboxInputForState(
  state: AppState,
  drafts: DraftMap,
  hiddenEmptyIds: readonly string[] = [],
): InboxInput {
  return {
    sessions: state.board.sessions,
    overview: state.overview,
    projects: state.projects,
    workspacePath: state.board.workspacePath,
    pinnedIds: state.sessionUi.pinned,
    archivedIds: state.sessionUi.archived,
    unreadIds: state.sessionUi.unread,
    mutedIds: state.sessionUi.muted,
    hiddenIds:
      hiddenEmptyIds.length === 0
        ? state.sessionUi.hidden
        : [...state.sessionUi.hidden, ...hiddenEmptyIds],
    pendingDeletedIds: state.pendingDelete?.hiddenIds ?? NO_SESSION_IDS,
    waiting: inboxWaitingSignalsFor(state),
    activeSessionId: state.board.activeSessionId,
    runningSessionId: runningSessionIdFor(state.board),
    runningSessionIds: runningSessionIdsOf(state.board),
    drafts,
    newThreadDraft: state.board.activeSessionId === null ? drafts.new ?? null : null,
  };
}

/** T71: everything that keeps an otherwise-empty session visible / unpruned. */
function emptyKeepStateFor(state: AppState, drafts: DraftMap, queues: QueueStore) {
  return {
    activeSessionId: state.board.activeSessionId,
    pendingSessionId: state.pendingSessionId,
    runningSessionIds: [...runningSessionIdsOf(state.board), ...(state.overview?.running_session_ids ?? [])],
    openSessionIds: state.preferences.openTabs.map((tab) => tab.sessionId),
    queuedSessionIds: queuedSessionIds(queues),
    pinnedIds: state.sessionUi.pinned,
    archivedIds: state.sessionUi.archived,
    hiddenIds: state.sessionUi.hidden,
    unreadIds: state.sessionUi.unread,
    mutedIds: state.sessionUi.muted,
    draftSessionIds: draftSessionIdsFromDrafts(drafts),
  };
}

/**
 * App-level shortcuts suspended while focus is inside the terminal panel
 * (T28). The terminal owns the keyboard; we only swallow these chords so the
 * WebView/browser cannot act on them either (⌘R reload, ⌘P print, ⌘F find,
 * ⌘W close …). Native text/OS chords (⌘C/V, ⌘Q, ⌘←) are never intercepted.
 */
const SUSPENDED_TERMINAL_KEYS = new Set([
  'k', 'f', 'p', 'w', 'r', 't', 'n', 'o', 'b', ',', '.', '=', '+', '-', '_', '0', "'", '\\',
  '1', '2', '3', '4', '5', '6', '7', '8', '9',
]);

/** macOS detection used for platform-aware shortcut labels and chords. */
const IS_MAC_PLATFORM = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);


/** T32: platform wording for reveal/open-in actions (Reveal in Finder, …). */
const PLATFORM = platformKind();
const REVEAL_LABEL = revealLabel(PLATFORM);

function initialNarrow(): boolean {
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function'
    ? window.matchMedia('(max-width: 1259px)').matches
    : false;
}

function workerFamilyFor(s: AppState) {
  return workerFamily(s.board, s.sessionUi, s.pendingDelete?.hiddenIds ?? [], runningSessionIdsForTabs(s.board));
}

function sectionOwnersFor(s: AppState) {
  return sectionOwners(s.board.workspacePath, s.board.sessions, s.board.activeSession,
    s.backgroundTabs.length ? [...s.backgroundTabs, ...(s.overview?.sessions ?? [])] : s.overview?.sessions ?? [],
    [...s.sessionUi.pinned, ...(s.pendingDelete?.hiddenIds ?? [])]);
}

// A bounded Home listing can be stale after a move. Only the current
// project's own primary records can authorize pin folder changes.
function projectPinOwners(s: AppState) {
  const workspace = normalizeProjectPath(s.board.workspacePath);
  const owners = sectionVersions(workspace, s.board.sessions, s.board.activeSession, s.overview?.sessions ?? [],
    [...s.sessionUi.archived, ...s.sessionUi.hidden, ...(s.pendingDelete?.hiddenIds ?? [])]);
  const local = new Set(s.board.sessions.map((row) => row.id));
  if (s.board.activeSession) local.add(s.board.activeSession.id);
  const pinned = new Set(s.sessionUi.pinned);
  for (const id of owners.keys()) {
    if (!workspace || !local.has(id) || !pinned.has(id)) owners.delete(id);
  }
  return owners;
}

function currentPin(s: AppState, id: string): PinOwner | undefined {
  if (!s.sessionUi.pinned.includes(id)) return;
  const createdAt = projectPinOwners(s).get(id);
  if (createdAt !== undefined) return { id, createdAt, workspace: normalizeProjectPath(s.board.workspacePath) };
}

function ownsPin(s: AppState, target?: PinOwner) {
  const owner = target && currentPin(s, target.id);
  return !!target && !!owner && target.workspace === owner.workspace && samePin(target, owner);
}

function ownsPinFolder(s: AppState, folder: PinFolder) {
  if (folder.workspace !== normalizeProjectPath(s.board.workspacePath) ||
      !s.sessionUi.pinFolders?.includes(folder)) return false;
  const owners = projectPinOwners(s);
  return folder.members.every((member) => owners.get(member.id) === member.createdAt);
}

function pinDialogCurrent(s: AppState, dialog: PinDialog) {
  return s.preferences.interfaceLayout === 'side' && s.sessionUi.pinFolders === dialog.folders &&
    (dialog.kind === 'name' ? ownsPinFolder(s, dialog.folder) : ownsPin(s, dialog.owner));
}

function sectionActionBlocked(state: AppState) {
  const s = state.tabSectionDialog ? { ...state, tabSectionDialog: null } : state;
  return displayTransitionLocked(s) || s.worktreeBusy !== null || s.permissionPending ||
    s.secretEditor || s.questions.pending.length || s.secretRequests.pending.length ||
    s.fileViewerOpen || s.quickOpenOpen || s.paletteOpen || s.usageSession || s.modelPickerOpen ||
    s.findOpen || s.mcpPickerOpen || s.artifactLibrary || s.messageNavSession || s.diagnostics ||
    s.renameOpen || s.deleteTarget || s.rewindTarget || s.moveTarget || s.fast?.status === 'confirming';
}

function sessionImportBlocked(s: AppState): string | undefined {
  const { board } = s;
  if (!validAccessWorkspace(board.workspacePath) || (board.activeSession?.id ?? null) !== board.activeSessionId) {
    return 'Open a project before importing a conversation';
  }
  if (board.busy || board.cancelling || s.sendingTurnId) return 'Finish the current turn first';
  // Exclude only the lock for the picker or review currently being checked.
  if (sectionActionBlocked(s.importing ? { ...s, importing: null } : s) || s.tabSectionDialog ||
      s.setupFromComposer || s.secretReview || s.openCodeImport || s.selection || s.switchingEffort ||
      s.forkingMessageId || s.compacting || s.rewinding || s.undoing || s.redoing ||
      (board.activeSessionId && s.pendingDelete?.hiddenIds.includes(board.activeSessionId))) {
    return 'Finish the current action first';
  }
}

function discardSessionImport(ticket?: string) {
  if (ticket) void cancelOpenCodeImport(ticket).catch(() => { /* The native review also expires. */ });
}

function ownsProjectName(s: AppState, target: ProjectNameTarget) {
  if (s.view !== target.view || s.composerOwner !== target.owner || s.board.workspacePath !== target.workspace ||
      s.overview?.workspace_path !== target.workspace || s.tabSectionDialog || s.settingsProjectAdding ||
      (target.view === 'settings' && s.settingsTab !== 'projects') ||
      sectionActionBlocked(s.projectNameTarget ? { ...s, projectNameTarget: null } : s)) return false;
  const projects = s.overview.projects.filter((row) => row.path === target.path);
  return projects.length === 1 && projects[0]?.name === target.folder;
}

function archiveBlocked(s: AppState) {
  return !!(sectionActionBlocked(s) || s.tabSelection || s.tabSectionDialog || s.sessionMenu ||
    s.projectMenuAnchor || s.worktreeMenuAnchor || s.setupFromComposer || s.secretReview ||
    s.view === 'settings' || s.shellMode || s.workspaceDock.expanded);
}

function currentSectionSelection(s: AppState, target: Pick<TabSelection, 'workspace' | 'ids'>) {
  const owners = sectionOwnersFor(s);
  return target.ids.length > 0 && target.ids.every((id) => owners.get(id)?.workspace === target.workspace);
}

// Two shell tabs can display the same chat. A picker, its row menu and
// pending reads belong to the original tab as well as the file strip.
function sameFileOwner(a: AppState, b: AppState) {
  return a.preferences.activeTabId === b.preferences.activeTabId &&
    a.composerOwner === b.composerOwner && sameComposerOrigin(a.board, b.board) &&
    a.board.activeSession?.created_at === b.board.activeSession?.created_at &&
    (a.board === b.board ||
      filesForBoard(a.fileTabs, a.board).root === filesForBoard(b.fileTabs, b.board).root);
}

function displayTransitionLocked(cur: AppState, restoring = false): boolean {
  return cur.phase !== 'ready' || cur.setupReconfigure || !!cur.pinFolderDialog || !!cur.projectNameTarget ||
    !!cur.workspaceAccessDialog || !!cur.tabSectionDialog || !!cur.snoozeDialog || !!cur.sessionJobs || !!cur.workerActivity || !!cur.workspaceStats || !!cur.sideQuestion || !!cur.goalSession ||
    (cur.navigating && !restoring) ||
    cur.pendingSessionId !== null || cur.resyncing || cur.workspaceBusy || cur.enablingEditing ||
    !!cur.importing || cur.deleting || cur.moving || cur.workspaceOpen ||
    currentPermission(cur.board.permissions) !== null || isUpdateInFlight(cur.update.phase);
}

function sameSetupDraft(previous: AppState, board: AppState['board']): boolean {
  const prior = previous.board;
  if (previous.phase !== 'ready' || !board.workspacePath || !sameComposerOrigin(prior, board)) return false;
  if (board.activeSessionId === null) return prior.activeSession === null && board.activeSession === null;
  return prior.activeSession?.id === board.activeSessionId && board.activeSession?.id === board.activeSessionId &&
    Number.isSafeInteger(board.activeSession.created_at) &&
    prior.activeSession.created_at === board.activeSession.created_at &&
    prior.activeSession.parent_id === board.activeSession.parent_id;
}

function samePickerOwner(previous: AppState, next: AppState) {
  return previous.composerOwner === next.composerOwner &&
    previous.preferences.activeTabId === next.preferences.activeTabId &&
    previous.board.models === next.board.models && sameSelectionOwner(previous.board, next.board) &&
    sameSetupDraft(previous, next.board);
}

function samePickerDraft(previous: AppState, next: AppState) {
  return previous.draft === next.draft && samePickerOwner(previous, next);
}

function providerSetupBusy(s: AppState): boolean {
  return s.phase !== 'ready' || s.workspaceBusy || s.pendingSessionId !== null || !!s.sendingTurnId ||
    s.board.busy || s.board.cancelling || runningSessionIdsOf(s.board).length > 0 || !!s.permissionPending ||
    !!currentPermission(s.board.permissions) || !!s.questions.pending.length || !!s.secretRequests.pending.length ||
    isUpdateInFlight(s.update.phase);
}

function queueControlsLocked(s: AppState): boolean {
  return displayTransitionLocked(s) || s.view !== 'workbench' || !!s.selection || !!s.switchingEffort ||
    !!s.questions.pending.length || !!s.secretRequests.pending.length;
}

function questionObscured(cur: AppState): boolean {
  return displayTransitionLocked(cur) || cur.view !== 'workbench' || !!cur.secretEditor ||
    !!cur.secretRequests.pending.length || cur.fast?.status === 'confirming' || !!cur.diagnostics ||
    !!cur.usageSession || !!cur.artifactLibrary || cur.paletteOpen || cur.modelPickerOpen ||
    cur.quickOpenOpen || cur.mcpPickerOpen || !!cur.messageNavSession || cur.renameOpen ||
    !!cur.deleteTarget || !!cur.rewindTarget || !!cur.moveTarget;
}

function selectionTransition(cur: AppState, restoring = false): boolean {
  return displayTransitionLocked(cur, restoring) || cur.view !== 'workbench' || cur.shellMode ||
    cur.sendingTurnId !== null || cur.compacting || cur.rewinding || cur.undoing || cur.redoing ||
    cur.worktreeBusy !== null || cur.forkingMessageId !== null ||
    (cur.board.activeSessionId !== null && !!cur.pendingDelete?.hiddenIds.includes(cur.board.activeSessionId));
}

function workspaceAccessBlocked(state: AppState, parent = workerParentId(state.board)): string | undefined {
  const { board } = state;
  if (!validAccessWorkspace(board.workspacePath)) return 'Open a workspace with a verified path';
  if (state.view !== 'workbench' || state.shellMode || parent !== null ||
      (board.activeSession?.id ?? null) !== board.activeSessionId) return 'Open a primary chat';
  if (board.busy || board.cancelling || runningSessionIdsOf(board).length || state.sendingTurnId) {
    return 'Wait for all running chats to finish';
  }
  // The confirmation itself blocks navigation. Ignore that one lock when
  // checking whether the rest of the displayed target is still idle.
  const s = state.workspaceAccessDialog ? { ...state, workspaceAccessDialog: null } : state;
  if (selectionTransition(s) || diagnosticsBlocked(s) || s.setupFromComposer || s.secretEditor ||
      s.usageSession || s.diagnostics || s.switchingEffort || s.selection || s.permissionPending ||
      s.worktreeSettingsSaving || s.sessionMenu || s.projectMenuAnchor || s.worktreeMenuAnchor ||
      s.findOpen || s.attachmentRead || s.renameBusy) return 'Another action is in progress';
}

function ownsWorkspaceAccess(s: AppState, target: WorkspaceAccessTarget): boolean {
  return s.workspaceAccessDialog === target && !s.paletteOpen && !workspaceAccessBlocked(s) &&
    s.board.workspacePath === target.workspace && s.composerOwner === target.owner &&
    s.composerRevision === target.revision && s.preferences.autoAcceptPermissions === target.global &&
    (s.workspaceAccess?.enabled ?? null) === target.current;
}

function ownsRename(s: AppState, target: TitleTarget): boolean {
  return s.phase === 'ready' && !s.setupReconfigure && !s.workspaceBusy && !s.pendingSessionId &&
    !isUpdateInFlight(s.update.phase) && !s.questions.pending.length && !s.secretRequests.pending.length &&
    !currentPermission(s.board.permissions) && !selectionDisabledReason(s.board) &&
    s.board.workspacePath === target.workspace && s.board.activeSessionId === target.session_id &&
    s.board.activeSession?.title === target.title;
}

function unsafeTitle(title: string): string | null {
  return hasCommandControl(title)
    ? 'Use a single-line title without control characters.' : null;
}

function pickerBlocked(cur: AppState): string | undefined {
  if (cur.switchingEffort) return 'Applying reasoning effort';
  if (cur.selection || cur.pendingSessionId || cur.workspaceBusy ||
      cur.navigating) return 'Wait for the switch to finish';
  if (cur.view !== 'workbench' || cur.shellMode) return 'Open a primary chat';
  if (cur.sendingTurnId) return 'Finish the running turn first';
  if (selectionTransition(cur) || cur.questions.pending.length ||
      cur.secretRequests.pending.length || cur.deleteTarget || cur.rewindTarget || cur.moveTarget ||
      cur.renameOpen) return 'Another action is in progress';
  return selectionDisabledReason(cur.board);
}

function effortBlocked(cur: AppState): string | undefined {
  return cur.modelPickerOpen ? 'Choose a model first' : pickerBlocked(cur) ?? effortDisabledReason(cur.board);
}

/** Provider retries precede the first chunk of a new assistant message.
 * A message already visible in this chat cannot be opening its stream. */
function freshRetryMessage(board: WorkbenchState, id: string) {
  return typeof id === 'string' && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id) &&
    !board.turns.some((turn) => turn.request?.id === id ||
      turn.blocks.some((block) => block.kind !== 'compaction' && block.messageId === id) ||
      turn.tools.some((tool) => tool.messageId === id));
}

function diagnosticsBlocked(s: AppState): string | undefined {
  if (s.phase !== 'ready' || s.setupReconfigure || s.workspaceOpen || s.workspaceBusy ||
      s.pendingSessionId || s.navigating || s.importing || s.deleting || s.moving || s.resyncing ||
      s.fast?.status === 'confirming' || s.artifactLibrary || s.messageNavSession || s.modelPickerOpen ||
      s.quickOpenOpen || s.fileViewerOpen || s.mcpPickerOpen || s.renameOpen ||
      s.deleteTarget || s.rewindTarget || s.moveTarget || s.secretRequests.pending.length ||
      s.questions.pending.length || currentPermission(s.board.permissions) ||
      isUpdateInFlight(s.update.phase)) return 'Another action is in progress';
}

function usageBlocked(s: AppState) {
  if (s.view !== 'workbench' || !s.board.activeSessionId ||
      s.board.activeSessionId !== s.board.activeSession?.id) return 'Open a chat to inspect context';
  if (s.workspaceStats || s.diagnostics || s.goalSession || s.sideQuestion ||
      s.workerActivity || s.sessionJobs || s.secretEditor || s.secretReview ||
      s.setupFromComposer || s.permissionPending || s.findOpen) return 'Another action is in progress';
  return diagnosticsBlocked(s);
}

function statsBlocked(s: AppState) {
  const { board } = s;
  if (s.view !== 'workbench' || s.shellMode || !validAccessWorkspace(board.workspacePath) ||
      (board.activeSession?.id ?? null) !== board.activeSessionId || workerParentId(board) !== null) {
    return 'Open a workspace chat or a new thread';
  }
  if (diagnosticsBlocked(s) || s.workerActivity || s.sessionJobs || s.diagnostics || s.pinFolderDialog ||
      s.tabSectionDialog || s.workspaceAccessDialog || s.snoozeDialog || s.permissionPending ||
      s.secretEditor || s.secretReview || s.setupFromComposer || s.sendingTurnId || s.findOpen || s.selection ||
      s.switchingEffort || s.worktreeBusy || s.undoing || s.redoing || s.rewinding || s.compacting || s.enablingEditing ||
      s.forkingMessageId || (board.activeSessionId && s.pendingDelete?.hiddenIds.includes(board.activeSessionId))) {
    return 'Another action is in progress';
  }
}

function sideQuestionBlocked(s: AppState, reviewing = false) {
  if (!asideTarget(s.board)) return 'Open a primary chat with an available model';
  return chatActionBlocked(s, reviewing);
}

function goalBlocked(s: AppState, reviewing = false) {
  if (!goalTarget(s.board)) return 'Choose a primary agent and an available model';
  return chatActionBlocked(s, reviewing);
}

function chatActionBlocked(s: AppState, reviewing: boolean) {
  if (s.board.cancelling || s.usageSession || s.workspaceStats || s.attachmentRead ||
      editingQuoteComment(s.quotes)) return 'Another action is in progress';
  // Ordinary primary-turn completion refreshes the same board. The host
  // independently validates the exact revision before every dispatch.
  return statsBlocked(reviewing && s.resyncing ? { ...s, resyncing: false } : s);
}

function ownsWorkspaceStats(s: AppState, review: NonNullable<AppState['workspaceStats']>) {
  const { target: { chat, mode, created_at } } = review;
  return review.generation === s.composerOwner && review.tab === s.preferences.activeTabId &&
    chat.workspace === s.board.workspacePath && chat.session_id === s.board.activeSessionId &&
    chat.agent === s.board.agent && chat.model === s.board.modelId && mode === s.board.mode &&
    created_at === (s.board.activeSession?.created_at ?? null);
}

function workspacePanelOwner(s: AppState, view = s.view) {
  return JSON.stringify([s.composerOwner, s.preferences.activeTabId, s.board.workspacePath,
    s.board.activeSessionId, s.board.activeSession?.created_at, s.pendingSessionId, view]);
}

function showWorkerActivity(s: AppState) {
  return s.view === 'workbench' && !s.shellMode && s.board.busy;
}

function activeWorkerOwner(s: AppState) {
  if (!showWorkerActivity(s)) return null;
  return workerOwner(s.board, s.composerOwner, s.preferences.activeTabId);
}

function workerReviewBlocked(s: AppState, reviewing = false) {
  const blocked = diagnosticsBlocked(reviewing && s.resyncing ? { ...s, resyncing: false } : s);
  return !!(blocked || s.workspaceStats || s.sessionJobs || s.paletteOpen || s.diagnostics || s.usageSession ||
    s.pinFolderDialog || s.tabSectionDialog || s.workspaceAccessDialog || s.snoozeDialog || s.permissionPending ||
    s.secretEditor || s.secretReview || s.setupFromComposer || s.sendingTurnId || s.findOpen || s.selection ||
    s.switchingEffort || s.worktreeBusy || s.undoing || s.redoing || s.rewinding || s.compacting || s.enablingEditing ||
    s.forkingMessageId || (s.board.activeSessionId && s.pendingDelete?.hiddenIds.includes(s.board.activeSessionId)));
}

function jobsTarget(s: AppState) {
  return s.view === 'workbench' && !s.shellMode
    ? sessionJobsOwner(s.board, s.preferences.activeTabId, s.composerOwner) : null;
}

function jobsBlocked(s: AppState, reviewing = false): string | undefined {
  if (!jobsTarget(s)) return 'Open a primary Build chat';
  if (s.workspaceStats) return 'Close workspace usage first';
  if (s.workerActivity) return 'Close active workers first';
  if (s.phase !== 'ready' || s.setupReconfigure || s.setupFromComposer || s.workspaceBusy || s.workspaceOpen ||
      s.pendingSessionId || s.navigating || s.selection || s.switchingEffort || s.board.cancelling ||
      s.deleting || s.moving || s.importing || s.worktreeBusy || s.compacting || s.undoing || s.redoing ||
      s.rewinding || s.enablingEditing || s.sendingTurnId || s.forkingMessageId || s.secretEditor ||
      s.pinFolderDialog || s.tabSectionDialog || s.workspaceAccessDialog || s.snoozeDialog || s.permissionPending ||
      s.fast?.status === 'confirming' || s.usageSession || s.diagnostics || s.artifactLibrary ||
      s.fileViewerOpen || s.findOpen || s.quickOpenOpen || s.modelPickerOpen || s.mcpPickerOpen ||
      s.messageNavSession || s.renameOpen || s.rewindTarget || s.deleteTarget || s.moveTarget ||
      s.questions.pending.length || s.secretRequests.pending.length || isUpdateInFlight(s.update.phase) ||
      (s.board.activeSessionId && s.pendingDelete?.hiddenIds.includes(s.board.activeSessionId)) ||
      (!reviewing && (s.resyncing || currentPermission(s.board.permissions)))) return 'Another action is in progress';
}

/** Saved artifacts stay readable when creation is disabled. Never borrow a
 * parent's files in a child transcript or during a pending workspace switch. */
function artifactsBlocked(s: AppState): string | undefined {
  const id = s.board.activeSessionId;
  if (!id || s.board.activeSession?.id !== id || s.board.activeSession.parent_id ||
      s.pendingDelete?.hiddenIds.includes(id) || !s.board.workspacePath || s.view !== 'workbench') {
    return 'Open a primary chat';
  }
  if (s.phase !== 'ready' || s.setupReconfigure || s.workspaceBusy || s.workspaceOpen ||
      s.pendingSessionId || s.navigating || s.deleting || s.moving || s.importing || s.artifactsPending ||
      s.selection || s.switchingEffort || s.enablingEditing ||
      s.findOpen || s.quickOpenOpen || s.fileViewerOpen || s.mcpPickerOpen || s.modelPickerOpen ||
      s.messageNavSession || s.renameOpen || s.rewindTarget || s.deleteTarget || s.moveTarget ||
      s.secretRequests.pending.length || s.questions.pending.length || currentPermission(s.board.permissions) ||
      isUpdateInFlight(s.update.phase)) return 'Another action is in progress';
}

/** A running turn, another screen, or a changing runtime revokes consent
 * immediately, even if the same target is subsequently restored. */
function fastUnavailable(s: AppState): string | undefined {
  if (s.view !== 'workbench' || s.shellMode || workerParentId(s.board) !== null) {
    return 'Open a primary chat or new thread';
  }
  if (s.board.busy || s.board.cancelling || s.sendingTurnId || s.board.runningSessionId ||
      runningSessionIdsOf(s.board).length) {
    return 'Wait for running turns to finish';
  }
  if (s.phase !== 'ready' || s.setupReconfigure || s.pendingSessionId || s.navigating ||
      s.workspaceOpen || s.workspaceBusy || s.importing || s.deleting || s.moving ||
      s.selection || s.switchingEffort || s.enablingEditing ||
      s.secretRequests.pending.length || s.questions.pending.length || currentPermission(s.board.permissions) ||
      s.deleteTarget || s.rewindTarget || s.moveTarget ||
      (s.board.activeSessionId && s.pendingDelete?.hiddenIds.includes(s.board.activeSessionId)) ||
      isUpdateInFlight(s.update.phase)) return 'Another action is in progress';
}

/** Resolve the next panel before React can paint the previous chat's
 * contents. Keep shared mode unchanged and avoid storage work on stream
 * updates, which normally change neither the owner nor the dock. */
function reconcileChatDock(previous: AppState, next: AppState): AppState {
  const wasEnabled = previous.preferences.rememberChatPanels;
  if (!next.preferences.rememberChatPanels) {
    return wasEnabled
      ? { ...next, workspaceDock: initialWorkspaceDockState(), chatDocks: [], reviewChangedFiles: null }
      : next;
  }
  const same = sameComposerOrigin(previous.board, next.board) &&
    previous.board.activeSession?.id === next.board.activeSession?.id;
  const here = next.phase === 'ready' && next.view === 'workbench' && !next.setupReconfigure;
  const wasHere = previous.phase === 'ready' && previous.view === 'workbench' && !previous.setupReconfigure;
  const changed = next.workspaceDock !== previous.workspaceDock;
  if (wasEnabled && same && here === wasHere && !changed) return next;

  const owner = chatDockOwner(next.board);
  let memory = next.chatDocks;
  // The unsent draft can be revisited within its own project only.
  if (previous.board.workspacePath !== next.board.workspacePath) {
    if (memory.some((item) => item.session === null)) memory = memory.filter((item) => item.session !== null);
  }
  if (!wasEnabled && owner) memory = recordChatDock([], owner, next.workspaceDock);
  if (!here || !owner) {
    return { ...next, workspaceDock: CLOSED_WORKSPACE_DOCK, chatDocks: memory, reviewChangedFiles: null };
  }
  // A Files/Review command from Home or Settings is an explicit opening.
  const explicit = same && !wasHere && changed && next.workspaceDock.open;
  if (!explicit && (!same || !wasEnabled || !wasHere)) {
    return { ...next, workspaceDock: restoreChatDock(memory, owner), chatDocks: memory, reviewChangedFiles: null };
  }
  const chatDocks = recordChatDock(memory, owner, next.workspaceDock);
  return chatDocks === next.chatDocks ? next : { ...next, chatDocks };
}

function initialAppState(): AppState {
  const narrow = initialNarrow();
  // Load + apply UI preferences synchronously so zoom / reduce-motion / colour
  // scheme are in effect on the very first paint (no flash).
  const preferences = loadPreferences();
  applyPreferencesToDocument(preferences);
  const sessionUi = loadSessionState();
  return {
    phase: 'loading',
    view: 'workbench',
    board: initialState(),
    questions: initialQuestionsState(),
    displayedQuestion: null,
    secretRequests: initialSecretRequestsState(),
    secretReview: null,
    secretEditor: null,
    setupFromComposer: false,
    startupError: '',
    setupReconfigure: false,
    draft: '',
    shellMode: false,
    fast: null,
    historyCursor: null,
    historyDraft: '',
    pendingAttachments: [],
    attachmentRead: null,
    composerOwner: 0,
    composerRevision: 0,
    rejected: null,
    sendingTurnId: null,
    quotes: [],
    historyNavSignal: 0,
    focusSignal: 0,
    searchFocusSignal: 0,
    searchInitialQuery: '',
    searchInitialWorkspace: '',
    overview: null,
    overviewLoading: false,
    overviewError: null,
    sessionScopeMode: 'auto',
    emptySessionIds: [],
    newThreadBaselineModelId: null,
    settingsOverview: null,
    settingsLoading: false,
    settingsError: null,
    permissionPending: null,
    permissionVisit: 0,
    requirePermissionRevision: false,
    permissionError: null,
    settingsWorkspace: null,
    openCodeImport: null,
    compactionPending: false,
    titleModelPending: false,
    titleModelError: null,
    autoResumePending: false,
    formatPending: false,
    artifactsPending: false,
    toolOptInPending: false,
    requireDecisionWorkspace: false,
    decisionsError: null,
    googleDecisionsError: null,
    localFeatureError: null,
    compatibleSkillsError: null,
    sessionControlError: null,
    artifactsError: null,
    autoResumeError: null,
    websearchProviderPending: false,
    websearchProviderError: null,
    subagentModelPending: false,
    subagentModelError: null,
    generalModelPending: false,
    generalModelError: null,
    preferences,
    accessModes: withoutPending(loadAccessModes()),
    workspaceAccess: null,
    workspaceAccessDialog: null,
    sessionUi,
    settingsSetup: null,
    settingsSetupLoading: false,
    settingsSetupError: null,
    settingsProjectAdding: false,
    settingsProjectError: null,
    notificationsPermission: 'unknown',
    remoteStatus: null,
    remoteLoading: false,
    remoteError: null,
    remoteBusy: false,
    paletteOpen: false,
    chatWindowOrigin: null,
    openingChatWindow: null,
    reopeningWindow: false,
    paletteMode: 'all',
    renameOpen: false,
    renameTarget: null,
    renameSuggest: false,
    renameBusy: false,
    renameError: null,
    composerMenu: null,
    mcpBinding: null,
    projects: [],
    projectNames: loadProjectNames(),
    projectNameTarget: null,
    projectMenuAnchor: null,
    worktrees: null,
    worktreesLoading: false,
    worktreesError: null,
    worktreeMenuAnchor: null,
    worktreeMenuTarget: 'name',
    worktreeBusy: null,
    worktreeCreateError: null,
    worktreeActionError: null,
    worktreeConfirmPath: null,
    worktreeSettings: null,
    worktreeSettingsLoading: false,
    worktreeSettingsError: null,
    worktreeSettingsSaving: false,
    worktreeSettingsSaveError: null,
    worktreeStartupReport: null,
    modelPickerOpen: false,
    settingsTab: 'preferences',
    compacting: false,
    workspaceDock: preferences.rememberChatPanels ? CLOSED_WORKSPACE_DOCK : initialWorkspaceDockState(),
    chatDocks: preferences.rememberChatPanels ? readChatDocks() : [],
    reviewChangedFiles: null,
    reviewRefreshKey: 0,
    narrow,
    workspaceOpen: false,
    workspaceBusy: false,
    workspaceError: null,
    update: initialUpdateState(),
    appVersion: null,
    pendingSessionId: null,
    selection: null,
    selectionRevision: 0,
    switchingEffort: null,
    sessionMenu: null,
    deleteTarget: null,
    deleting: false,
    deleteError: null,
    pendingDelete: null,
    enablingEditing: false,
    undoing: false,
    redoing: false,
    importing: null,
    resyncing: false,
    forkingMessageId: null,
    stoppingSessionIds: [],
    tabFailures: [],
    backgroundTabs: [],
    rewindTarget: null,
    rewinding: false,
    rewindError: null,
    moveTarget: null,
    moving: false,
    moveError: null,
    sidebarReveal: null,
    toasts: [],
    followLatest: true,
    showJump: false,
    closedTabs: loadClosedTabs(),
    closedWorkspaceIds: new Map(),
    closedMetadataReady: false,
    closedLookup: null,
    tabSections: loadTabSections(),
    tabSelection: null,
    tabSectionDialog: null,
    pinFolderDialog: null,
    snoozeDialog: null,
    navigation: initialNavigation,
    navigating: false,
    mcpPickerOpen: false,
    messageNavSession: null,
    artifactLibrary: null,
    workerActivity: null,
    sessionJobs: null,
    diagnostics: null,
    usageSession: null,
    sideQuestion: null,
    goalSession: null,
    goalRevision: 0,
    workspaceStats: null,
    messageNavAnnouncement: null,
    findOpen: false,
    findQuery: '',
    findIndex: 0,
    findTotal: 0,
    findRects: [],
    findPreviewRows: [],
    terminalOpen: false,
    openInEditors: [...FALLBACK_OPEN_IN_EDITORS],
    quickOpenOpen: false,
    quickOpenScope: 'workspace',
    fileViewerOpen: false,
    fileViewerPath: '',
    fileTabs: loadFileTabs(),
    sourceComments: loadSourceComments(),
    fileViewerFile: null,
    fileViewerLoading: false,
    fileViewerError: null,
    fileViewerWatch: { seq: 0, kind: 'changed' },
    filesWatchTick: 0,
    quickOpenWatchTick: 0,
    paletteWatchTick: 0,
  };
}

export function App() {
  const [state, setState] = useState<AppState>(initialAppState);
  const [recentModels, setRecentModels] = useState(loadRecentModels);
  useEffect(() => {
    const sync = (event: StorageEvent) => {
      if (event.key === null || event.key === RECENT_MODELS_KEY) setRecentModels(loadRecentModels());
    };
    window.addEventListener('storage', sync);
    return () => window.removeEventListener('storage', sync);
  }, []);
  const ref = useRef<AppState>(state);
  const setupRefresh = useRef(0);
  const [mcpDrafts] = useState(() => new McpDrafts());
  const [reviewFiles] = useState<ReviewFileMemory>(() => new Map());
  const [reviewCommentRequest, setReviewCommentRequest] = useState<ReviewCommentRequest | null>(null);
  const pendingReviewComment = useRef<ReviewCommentRequest | null>(null);
  useLayoutEffect(() => () => pendingReviewComment.current?.finish(), []);
  const [permissionProgress, setPermissionProgress] = useState<ReplyProgress<PermissionRequest> | null>(null);
  const [questionProgress, setQuestionProgress] = useState<ReplyProgress<PendingQuestion> | null>(null);
  const [permissionReplies] = useState(() => new PendingReply<PermissionRequest>(15_000, setPermissionProgress));
  const [questionDrafts] = useState(() => new QuestionDrafts());
  const [secretProgress, setSecretProgress] = useState<ReplyProgress<PendingSecretRequest> | null>(null);
  const [secretReplies] = useState(() => new PendingReply<PendingSecretRequest>(30_000, setSecretProgress));
  const [secretConflicts] = useState(() => new WeakSet<PendingSecretRequest>());
  const secretClaim = useRef<{ request: PendingSecretRequest; choice: SecretChoice } | null>(null);
  const secretLoad = useRef(0);
  const secretRevision = useRef(0);
  const [checkingSecret, setCheckingSecret] = useState<SecretReview | null>(null);
  const secretProbe = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const [questionReplies] = useState(() => new PendingReply<PendingQuestion>(30_000, setQuestionProgress));
  const automaticReplies = useRef(new Map<string, {
    root: string; sessionId: string; sender: PendingReply<PermissionRequest>;
  }>());
  const [automaticProgress, setAutomaticProgress] = useState(new Map<string, ReplyProgress<PermissionRequest>>());
  const lastAllowed = useRef<string | null>(null);
  const replyMount = useRef(0);
  const chipMenuSequence = useRef(0);
  const questionLoad = useRef(0);
  useEffect(() => () => {
    replyMount.current += 1;
    const importing = ref.current.importing;
    if (!importing?.committing) discardSessionImport(importing?.review?.ticket);
    questionLoad.current += 1;
    secretLoad.current += 1;
    secretClaim.current = null;
    secretReplies.clear();
    clearTimeout(secretProbe.current);
    secretProbe.current = undefined;
    lastAllowed.current = null;
    permissionReplies.clear();
    questionReplies.clear();
    questionDrafts.clear();
    for (const reply of automaticReplies.current.values()) reply.sender.clear();
    automaticReplies.current.clear();
  }, [permissionReplies, questionReplies, questionDrafts, secretReplies]);
  const pinRevision = useRef(0);
  const homeReadRevision = useRef(0);
  const [sectionHistory] = useState(() => new TabSectionHistory());
  const [archiveHistory] = useState(() => new ArchiveHistory());
  const archiveToast = useRef<{ id: number; batch: ArchiveBatch; direction: SectionDirection } | null>(null);
  const archiveReplay = useRef<ArchiveBatch | null>(null);
  const sectionToast = useRef<{ token: number; id: number } | null>(null);
  const [diagnosticHistory] = useState(() => new DiagnosticHistory());
  useEffect(() => () => diagnosticHistory.clear(), [diagnosticHistory]);
  const panelClosedAt = useRef<number | null>(null);
  const settlingFailures = useRef(new Set<TabFailure>());
  const keyboardTab = useRef<{ load: KeyboardTabLoad; valid: (s: AppState) => boolean } | null>(null);
  useEffect(() => () => keyboardTab.current?.load.cancel(), []);
  const [draftBook, setDraftBook] = useState(() => loadWorkspaceDrafts());
  const draftBookRef = useRef(draftBook);
  const [draftStorageFailed, setDraftStorageFailed] = useState(false);
  useEffect(() => { migrateWorkspaceDrafts(draftBookRef.current); }, []);

  function commitDraftBook(next: DraftBook) {
    if (next === draftBookRef.current) return;
    draftBookRef.current = next;
    setDraftBook(next);
    setDraftStorageFailed(!saveWorkspaceDrafts(next));
  }

  function rememberDraft(patch: Partial<Omit<WorkspaceDraft, 'workspace'>>, workspace = ref.current.board.workspacePath) {
    if ('text' in patch) composerScroll.forget(workspace, null);
    commitDraftBook(patchDraft(draftBookRef.current, workspace, patch));
  }

  const newThreadMeta = draftAt(draftBook, state.board.workspacePath)?.choice ?? null;
  // Session creation is broadcast to every listener. Only the reply to
  // this invocation can identify which root actually received the draft.
  const firstSendRef = useRef<FirstSend | null>(null);
  const pendingStop = useRef<PendingStop | null>(null);
  const steeringInFlight = useRef(new Set<string>());
  const [directSteers] = useState(() => new DirectSteers());
  const [steerRecoveries, setSteerRecoveries] = useState(directSteers.recovery);
  useLayoutEffect(() => () => directSteers.clear(), [directSteers]);
  const stopConfirmations = useRef(new Set<number>());
  useEffect(() => {
    const timers = stopConfirmations.current;
    return () => {
      pendingStop.current?.discard();
      for (const timer of timers) window.clearTimeout(timer);
      timers.clear();
    };
  }, []);
  // History rows are plain text, even when identical to the parked draft.
  // Keep offsets only, never a second copy of staged files.
  const historyMarks = useRef<SavedMarks>(new Map());
  const contextRead = useRef<symbol | null>(null);
  const fileMentionEpoch = useRef(0);
  const draftRead = useRef<AttachmentRead | null>(null);
  const update = useCallback((updater: (current: AppState) => AppState) => {
    let next = updater(ref.current);
    if (next === ref.current) return;
    // A partial refresh or hidden-board cache cannot downgrade a current host.
    if (ref.current.board.steering !== undefined && next.board.steering === undefined) {
      next = { ...next, board: { ...next.board, steering: null } };
    }
    const first = firstSendRef.current;
    if (first && !first.replaced && next.accessModes !== ref.current.accessModes) {
      first.mode = next.accessModes[NEW_CHAT_ACCESS_KEY];
    }
    if (first && !first.replaced && (next.board.workspacePath !== first.workspace ||
        (ref.current.board.activeSessionId !== null && next.board.activeSessionId === null))) {
      // A new draft can be opened before the previous send returns. Its
      // choices and content must never be migrated by that earlier reply.
      first.replaced = true;
      const sameWorkspace = next.board.workspacePath === first.workspace;
      if (sameWorkspace) rememberDraft({ choice: undefined, access: undefined });
      else first.parked = draftAt(draftBookRef.current, first.workspace);
      next = { ...next, sourceComments: next.sourceComments.filter((note) =>
        note.session !== null || note.workspace !== first.workspace) };
      if (next.chatDocks.some((entry) => entry.session === null)) {
        next = { ...next, chatDocks: next.chatDocks.filter((entry) => entry.session !== null) };
      }
      if (sameWorkspace && next.accessModes[NEW_CHAT_ACCESS_KEY] !== undefined) {
        const accessModes = { ...next.accessModes };
        delete accessModes[NEW_CHAT_ACCESS_KEY];
        next = { ...next, accessModes };
      }
    }
    // Revoke a pending selection at the first transition. Returning to the
    // same tab before the old reply arrives must not restore its authority.
    const prior = ref.current;
    // An open panel only authorizes a shell in the project where it was
    // requested. The panel disposes that project's PTYs on a workspace switch.
    if (next.terminalOpen && prior.board.workspacePath !== next.board.workspacePath) {
      next = { ...next, terminalOpen: false };
    }
    // Keep the host capability across every settings replacement, including
    // partial replies from other preferences and switches between projects.
    if (!next.requirePermissionRevision && (prior.requirePermissionRevision ||
        (prior.settingsOverview !== next.settingsOverview && hasPermissionRevision(next.settingsOverview)))) {
      next = { ...next, requirePermissionRevision: true };
    }
    if (prior.view === 'settings' && prior.settingsTab === 'permissions' &&
        (next.view !== 'settings' || next.settingsTab !== 'permissions')) {
      next = { ...next, permissionVisit: prior.permissionVisit + 1 };
    }
    if (!next.requireDecisionWorkspace && (prior.requireDecisionWorkspace ||
        (prior.settingsOverview !== next.settingsOverview && usesDecisionWorkspaces(next.settingsOverview)))) {
      next = { ...next, requireDecisionWorkspace: true };
    }
    if (next.openCodeImport && (importBlocked(next) || prior.settingsOverview !== next.settingsOverview ||
        prior.preferences.activeTabId !== next.preferences.activeTabId || !sameComposerOrigin(prior.board, next.board) ||
        prior.board.activeSession?.created_at !== next.board.activeSession?.created_at)) {
      next = { ...next, openCodeImport: null };
    }
    const selectionOwnerChanged = !sameSelectionOwner(prior.board, next.board);
    if (selectionOwnerChanged || prior.view !== next.view ||
        (next.workspaceDock.open && (!prior.workspaceDock.open || next.workspaceDock.tab !== prior.workspaceDock.tab)) ||
        (next.fileViewerOpen && !prior.fileViewerOpen) || (next.terminalOpen && !prior.terminalOpen)) {
      panelClosedAt.current = null;
    }
    if (next.secretEditor && (
      next.phase !== 'ready' || next.view !== 'workbench' || next.setupReconfigure ||
      next.workspaceBusy || next.pendingSessionId !== null || next.shellMode ||
      !sameComposerOrigin(prior.board, next.board) || isUpdateInFlight(next.update.phase) ||
      currentPermission(next.board.permissions) || next.questions.pending.length ||
      next.secretRequests.pending.length
    )) {
      next = { ...next, secretEditor: null };
    }
    if (next.setupDestination && next.setupDestination === prior.setupDestination && next.setupReconfigure &&
        (providerSetupBusy(next) || next.preferences.activeTabId !== prior.preferences.activeTabId ||
          prior.composerOwner !== next.composerOwner || !sameSetupDraft(prior, next.board))) {
      next = {
        ...next, setupReconfigure: false, view: next.phase === 'ready' ? 'settings' : next.view,
        setupReturn: { target: next.setupDestination, interrupted: true },
      };
    }
    if (!next.setupReconfigure && (next.setupFromComposer || next.setupDestination)) {
      next = { ...next, setupFromComposer: false, setupDestination: undefined };
    }
    if (next.setupReturn && (next.view !== 'settings' || next.settingsTab !== 'providers')) {
      next = { ...next, setupReturn: undefined };
    }
    if (next.switchingEffort && (selectionTransition(next) || next.selection ||
        !ownsEffortSelection(next.board, next.switchingEffort))) {
      next = { ...next, switchingEffort: null };
    }
    if (next.selection && (selectionOwnerChanged || selectionTransition(next, next.selection.restoring) ||
        !ownsSelection(next.board, next.selection))) {
      next = { ...next, selection: null };
    }
    if (next.modelPickerOpen && (selectionOwnerChanged || pickerBlocked(next) ||
        (prior.modelPickerOpen && !samePickerDraft(prior, next)))) {
      next = { ...next, modelPickerOpen: false };
    }
    if (next.modelPickerRestore && ((prior.modelPickerOpen && !next.modelPickerOpen) ||
        !samePickerDraft(prior, next) || next.view !== 'workbench' || pickerBlocked(next))) {
      next = { ...next, modelPickerRestore: undefined };
    }
    if (selectionOwnerChanged || prior.selection !== next.selection || prior.switchingEffort !== next.switchingEffort ||
        prior.view !== next.view || prior.pendingSessionId !== next.pendingSessionId ||
        prior.board.busy !== next.board.busy || prior.board.cancelling !== next.board.cancelling ||
        selectionTransition(prior) !== selectionTransition(next) ||
        (next.modelPickerOpen && !prior.modelPickerOpen)) {
      next = { ...next, selectionRevision: prior.selectionRevision + 1 };
    }
    // Never claim /fast or /speed using a different project's command list.
    if (next.composerMenu && next.board.workspacePath !== ref.current.board.workspacePath) {
      next = { ...next, composerMenu: null };
    }
    if (next.fast && (fastUnavailable(next) || !sameFastTarget(next.fast.target, fastTarget(next.board)) ||
        (next.fast.status === 'confirming' && (next.paletteOpen || next.modelPickerOpen ||
          next.artifactLibrary || next.messageNavSession || next.mcpPickerOpen || next.renameOpen ||
          next.fileViewerOpen || next.quickOpenOpen)))) {
      next = { ...next, fast: null };
    }
    // A permission, question or secret prompt always takes priority. Closing
    // the inspector also abandons any pending result from its native picker.
    if (next.usageSession && (next.board.activeSessionId !== next.usageSession ||
        next.board.workspacePath !== ref.current.board.workspacePath ||
        next.preferences.activeTabId !== ref.current.preferences.activeTabId ||
        next.board.activeSession?.created_at !== ref.current.board.activeSession?.created_at ||
        next.paletteOpen || usageBlocked(next))) {
      next = { ...next, usageSession: null };
    }
    // Revoke the timer synchronously, including a rapid A → B → A switch.
    // A paused recording never resumes on its own after a private prompt.
    const clearRecording = prior.board.workspacePath !== next.board.workspacePath ||
      next.phase !== 'ready' || next.setupReconfigure;
    if (clearRecording) diagnosticHistory.clear();
    else if (next.secretEditor || next.secretRequests.pending.length || next.questions.pending.length ||
        next.permissionPending || currentPermission(next.board.permissions)) diagnosticHistory.pause(true);
    if (next.diagnostics && (clearRecording || next.paletteOpen || diagnosticsBlocked(next))) {
      next = { ...next, diagnostics: null };
    } else if (next.diagnostics && prior.diagnostics === next.diagnostics &&
        (selectionOwnerChanged || workspacePanelOwner(prior) !== workspacePanelOwner(next) ||
         prior.board.models !== next.board.models || prior.settingsOverview !== next.settingsOverview ||
         prior.settingsSetup !== next.settingsSetup || prior.selection !== next.selection ||
         prior.settingsLoading !== next.settingsLoading || prior.settingsSetupLoading !== next.settingsSetupLoading)) {
      // Rotate the provider check's owner even during A → B → A. Preserve
      // the user's snapshot, open file and any existing recording.
      next = { ...next, diagnostics: { ...next.diagnostics } };
    }
    if (next.artifactLibrary && (next.artifactLibrary.sessionId !== next.board.activeSessionId ||
        next.artifactLibrary.workspace !== next.board.workspacePath || next.paletteOpen || artifactsBlocked(next))) {
      next = { ...next, artifactLibrary: null };
    }
    // Never paint a previous chat's loaded snapshot in a new workspace,
    // including the render before the origin effects have run.
    if ((next.fileViewerOpen || next.quickOpenOpen) &&
        (!sameFileOwner(ref.current, next) || next.view !== 'workbench' ||
          next.phase !== 'ready' || next.setupReconfigure)) {
      next = {
        ...next, fileViewerOpen: false, quickOpenOpen: false, fileViewerPath: '', fileViewerDiagnosticWorkspace: undefined,
        fileViewerLine: undefined, fileViewerColumn: undefined, fileViewerEndLine: undefined, fileViewerFile: null, fileViewerLoading: false,
        fileViewerError: null,
      };
    }
    const change = next.reviewChange;
    if (change && (!dockTabOpen(next.workspaceDock, 'review') || next.view !== 'workbench' ||
        next.phase !== 'ready' || next.setupReconfigure || next.workspaceBusy || next.navigating ||
        next.pendingSessionId !== null || change.sessionId !== next.board.activeSessionId ||
        change.workspace !== next.board.workspacePath || change.tab !== next.preferences.activeTabId ||
        change.owner !== next.composerOwner)) {
      next = { ...next, reviewChange: undefined };
    }
    const file = next.reviewFile;
    if (file && (next.reviewChange || !dockTabOpen(next.workspaceDock, 'review') ||
        next.view !== 'workbench' || next.phase !== 'ready' || next.setupReconfigure ||
        next.workspaceBusy || next.navigating || next.pendingSessionId !== null ||
        file.sessionId !== next.board.activeSessionId || file.target.expectedWorkspace !== next.board.workspacePath ||
        file.agent !== next.board.agent || file.tab !== next.preferences.activeTabId || file.owner !== next.composerOwner)) {
      // Abandon a stale targeted request before another project can adopt
      // its selection or silently start an ordinary review in its place.
      next = { ...next, reviewFile: undefined, workspaceDock: !next.reviewChange && dockTabOpen(next.workspaceDock, 'review')
        ? closeWorkspaceDockTab(next.workspaceDock, 'review') : next.workspaceDock };
    }
    const jump = next.fileViewerHeading;
    if (jump && (!fileLinkAvailable(next) || next.fileViewerError !== null || next.fileViewerLine !== undefined ||
        jump.tab !== next.preferences.activeTabId || jump.owner !== next.composerOwner ||
        jump.watch !== next.fileViewerWatch.seq || jump.tabs !== filesForBoard(next.fileTabs, next.board) ||
        jump.tabs.active !== next.fileViewerPath || jump.file !== next.fileViewerFile ||
        (jump.file && jump.file.path !== next.fileViewerPath))) {
      next = { ...next, fileViewerHeading: undefined };
    }
    if (next.quickOpenOpen && (currentPermission(next.board.permissions) || next.secretRequests.pending.length)) {
      next = { ...next, quickOpenOpen: false };
    }
    // A shell prompt never follows navigation into another context.
    if (next.shellMode && (next.view !== 'workbench' || next.setupReconfigure ||
        next.board.mode !== 'build' || !sameComposerOrigin(prior.board, next.board) ||
        prior.preferences.activeTabId !== next.preferences.activeTabId ||
        prior.board.activeSession?.created_at !== next.board.activeSession?.created_at ||
        next.board.activeSession?.parent_id !== null || next.board.activeSession?.mode !== 'build' ||
        next.board.activeSession.id !== next.board.activeSessionId)) {
      next = { ...next, shellMode: false };
    }
    if (!next.shellMode && next.shellDenial) next = { ...next, shellDenial: undefined };
    // Retire old attachment reads and context before rendering the new
    // composer. Identity alone misses a switch away and back, or edits the
    // user has since erased while a send was awaiting the host.
    const previous = ref.current;
    const workspace = next.board.workspacePath;
    const changedWorkspace = workspace !== previous.board.workspacePath;
    // Project the incoming owner's pending buckets before the first paint.
    // Named chats keep their globally unique ids through moves and switches.
    if (changedWorkspace) {
      archiveHistory.clear();
      archiveReplay.current = null;
      if (archiveToast.current) {
        const { id } = archiveToast.current;
        window.clearTimeout(toastTimersRef.current.get(id));
        toastTimersRef.current.delete(id);
        archiveToast.current = null;
        next = { ...next, toasts: next.toasts.filter((toast) => toast.id !== id) };
      }
      const pending = draftAt(draftBookRef.current, workspace);
      draftsRef.current = projectPending(draftsRef.current, pending?.text);
      setDraftsRevision((revision) => revision + 1);
      queuesRef.current = projectPending(queuesRef.current, pending?.queue);
      setQueues(queuesRef.current);
      heldQueuesRef.current.delete(NEW_THREAD_QUEUE_KEY);
      if (pending?.held) heldQueuesRef.current.add(NEW_THREAD_QUEUE_KEY);
      if (pendingDrainRef.current?.awaitingAdoption) {
        pendingDrainRef.current = null;
        clearDrainTimer();
      }
      next = {
        ...next,
        worktrees: null, worktreesError: null, worktreeSettings: null,
        accessModes: projectPending(next.accessModes, pending?.access),
        historyCursor: null, historyDraft: '', draftEffort: undefined,
        newThreadBaselineModelId: null,
      };
    }
    const enteringDraft = next.phase === 'ready' && workspace && next.board.activeSessionId === null &&
      (changedWorkspace || previous.phase !== 'ready' || previous.board.activeSessionId !== null);
    let restore: ModelSelection | null = null;
    if (enteringDraft) {
      const pending = draftAt(draftBookRef.current, workspace);
      if (!selectionTransition(next, true) && !next.selection && !next.switchingEffort &&
          firstSendRef.current?.workspace !== workspace) {
        restore = draftSelection(next.board, pending?.choice);
      }
      next = {
        ...next,
        draft: pending?.text ?? '', draftEffort: undefined,
        newThreadBaselineModelId: pending?.choice?.baselineModelId ?? baseModel(next.board),
        selection: restore,
      };
    }
    const changedOwner = !sameComposerOrigin(previous.board, next.board) ||
      (!!previous.board.activeSession && !!next.board.activeSession &&
        previous.board.activeSession.created_at !== next.board.activeSession.created_at) ||
      ((previous.board.sessions !== next.board.sessions || previous.board.activeSession !== next.board.activeSession) &&
        workerParentId(previous.board) !== workerParentId(next.board)) ||
      next.phase !== previous.phase || next.setupReconfigure !== previous.setupReconfigure;
    // Duplicate tabs share a chat. Invalidate a pending context read
    // even if the original tab becomes active again before it resolves.
    if (contextRead.current && (changedOwner || previous.preferences.activeTabId !== next.preferences.activeTabId ||
        next.view !== 'workbench' || next.pendingSessionId || next.workspaceBusy || next.navigating)) {
      contextRead.current = null;
    }
    const planJump = next.planJump;
    if (planJump && (changedOwner || previous.board.activeSession?.created_at !== next.board.activeSession?.created_at ||
        next.paletteOpen || !workbenchInputAvailable(next) ||
        !dockTabOpen(next.workspaceDock, 'inspector') || planJump.tab !== next.preferences.activeTabId ||
        planJump.owner !== next.composerOwner || (previous.planJump === planJump &&
          (next.draft !== previous.draft || next.focusSignal !== previous.focusSignal)))) {
      next = { ...next, planJump: undefined };
    }
    const goal = next.goalSession;
    if (goal && (changedOwner || next.paletteOpen || goalBlocked(next, true) || next.sideQuestion ||
        goal.tab !== next.preferences.activeTabId || goal.generation !== next.composerOwner ||
        !sameGoalTarget(goal.target, goalTarget(next.board)))) {
      next = { ...next, goalSession: null };
    }
    const aside = next.sideQuestion;
    if (aside && (changedOwner || next.paletteOpen || sideQuestionBlocked(next, true) ||
        aside.tab !== next.preferences.activeTabId || aside.generation !== next.composerOwner ||
        !sameAsideTarget(aside.target, asideTarget(next.board)))) {
      next = { ...next, sideQuestion: null };
    }
    if (next.workspaceStats && (changedOwner || next.usageSession || next.paletteOpen ||
        statsBlocked(next) || !ownsWorkspaceStats(next, next.workspaceStats))) {
      next = { ...next, workspaceStats: null };
    }
    if (next.workerActivity) {
      if (changedOwner || workerReviewBlocked(next, true) ||
          !sameWorkerOwner(next.workerActivity.owner, activeWorkerOwner(next))) {
        next = { ...next, workerActivity: null };
      } else if (!previous.resyncing && next.resyncing) {
        // Every child completion refreshes the board. Keep the dialog open
        // for siblings but revoke any confirmation, even in a batched sync.
        next = { ...next, workerActivity: { ...next.workerActivity, revision: next.workerActivity.revision + 1 } };
      }
    }
    if (next.sessionJobs) {
      // A read or stop can itself ask for permission. Park the same request
      // behind that dialog, but revoke unsubmitted confirmation on interruption.
      if (changedOwner || next.paletteOpen || jobsBlocked(next, true) ||
          !sameJobsOwner(next.sessionJobs.owner, jobsTarget(next))) {
        next = { ...next, sessionJobs: null };
      } else if (next.sessionJobs.confirming && (currentPermission(next.board.permissions) || next.resyncing)) {
        next = { ...next, sessionJobs: { ...next.sessionJobs, confirming: undefined } };
      } else if (next.sessionJobs.copy) {
        const sessionJobs = next.resyncing || getContextMenuRequest() ? interruptJobCopy(next.sessionJobs)
          : reconcileJobCopy(next.sessionJobs, next.board.permissions);
        if (sessionJobs !== next.sessionJobs) next = { ...next, sessionJobs };
      }
    }
    if (next.chatWindowOrigin && (changedOwner || next.view !== 'workbench' ||
        (!next.paletteOpen && !next.sessionMenu))) {
      next = { ...next, chatWindowOrigin: null };
    }
    if (next.findOpen && (changedOwner || next.view !== 'workbench' || next.phase !== 'ready' ||
        next.setupReconfigure || next.questions.pending.length || next.secretRequests.pending.length ||
        currentPermission(next.board.permissions))) {
      next = {
        ...next, findOpen: false, findQuery: '', findMessage: undefined, findIndex: 0, findTotal: 0, findRects: [], findPreviewRows: [],
      };
    }
    // A display switch can finish while a permission is under review. The
    // dialog owns focus until dismissal, which already restores the composer.
    if (next.focusSignal !== previous.focusSignal &&
        (next.sideQuestion || next.goalSession || next.workspaceStats || next.workerActivity || next.sessionJobs || currentPermission(next.board.permissions))) {
      next = { ...next, focusSignal: previous.focusSignal };
    }
    if (changedOwner) {
      // Opening or closing setup retires pending reads, but the same tab's
      // draft can keep its staged content. Media limits and fees are reviewed
      // against the fresh board on render and again before dispatch.
      const keep = previous.setupReconfigure !== next.setupReconfigure && next.phase === 'ready' &&
        previous.preferences.activeTabId === next.preferences.activeTabId && previous.draft === next.draft &&
        sameSetupDraft(previous, next.board);
      next = {
        ...next, composerOwner: previous.composerOwner + 1, attachmentRead: null,
        toasts: next.toasts.filter((toast) => !toast.action?.queueReview && !toast.action?.terminalLink),
        pendingAttachments: keep ? next.pendingAttachments : [], quotes: keep ? next.quotes : [], worktreeMenuAnchor: null,
        renameOpen: false, renameTarget: null, renameSuggest: false, renameBusy: false,
      };
    }
    if (changedOwner || next.draft !== previous.draft || next.composerMenu !== previous.composerMenu) {
      const binding = changedOwner
        ? mcpDrafts.switch(previous.board, previous.mcpBinding, next.board, next.draft)
        : bindMcpDraft(previous.mcpBinding, next.draft, next.composerMenu?.mcp_prompts ?? []);
      if (binding !== next.mcpBinding) next = { ...next, mcpBinding: binding };
    }
    // Draft replacements outside the editor have no trustworthy edit range.
    // A rejected send restores its own immutable media snapshot separately.
    if (previous.draft !== next.draft && next.pendingAttachments === previous.pendingAttachments &&
        next.pendingAttachments.some((file) => file.mentions?.length)) {
      next = { ...next, pendingAttachments: plainAttachments(next.pendingAttachments) };
    }
    if (changedOwner || next.historyCursor === null) historyMarks.current.clear();
    if (next.renameTarget && ((!next.renameOpen && !next.renameBusy) ||
        next.view !== previous.view || !ownsRename(next, next.renameTarget))) {
      next = {
        ...next, renameOpen: false, renameTarget: null, renameSuggest: false,
        renameBusy: false, renameError: null,
      };
    }
    if (changedOwner || changedInputs(previous, next) ||
        previous.board.modelId !== next.board.modelId || previous.board.agent !== next.board.agent ||
        previous.board.reasoningEffort !== next.board.reasoningEffort || previous.board.mode !== next.board.mode ||
        previous.view !== next.view || previous.shellMode !== next.shellMode ||
        previous.workspaceBusy !== next.workspaceBusy || previous.pendingSessionId !== next.pendingSessionId) {
      next = { ...next, composerRevision: previous.composerRevision + 1 };
    }
    // Revoke on the first transition, including a trip away and back to
    // the same tab or draft while a native picker is still resolving.
    if (next.importing && (previous.composerRevision !== next.composerRevision ||
        previous.preferences.activeTabId !== next.preferences.activeTabId ||
        sessionImportBlocked(next))) {
      next = { ...next, importing: null };
    }
    if (previous.importing?.review && !previous.importing.committing && !next.importing) {
      discardSessionImport(previous.importing.review.ticket);
    }
    // The same chat can be visible in two shell tabs. Even a round trip
    // during one render invalidates an old row menu or pointer gesture.
    if (previous.preferences.activeTabId !== next.preferences.activeTabId ||
        previous.workspaceDock !== next.workspaceDock || previous.attachmentRead !== next.attachmentRead ||
        previous.paletteOpen !== next.paletteOpen || previous.fileViewerOpen !== next.fileViewerOpen) {
      fileMentionEpoch.current++;
    }
    // A reference command belongs to the exact draft and tab that opened
    // the palette. A round trip through another tab revokes it permanently.
    if (next.paletteReference && (next.paletteReference.phase !== (next.paletteOpen ? 'menu' : 'launch') ||
        previous.composerRevision !== next.composerRevision ||
        previous.preferences.activeTabId !== next.preferences.activeTabId ||
        !primaryComposerAvailable(next.paletteOpen ? { ...next, paletteOpen: false } : next))) {
      next = { ...next, paletteReference: undefined };
    }
    // Suggestions only belong to the untouched, still-visible draft. Never
    // resurface one after the user types, stages context or chooses a checkout.
    if (next.checkoutOffer && (changedOwner || changedInputs(previous, next) ||
        next.worktreeMenuAnchor || next.workspaceBusy || next.worktreeBusy || next.shellMode ||
        next.preferences.activeTabId !== previous.preferences.activeTabId ||
        next.board.agent !== previous.board.agent || next.board.modelId !== previous.board.modelId ||
        next.board.mode !== previous.board.mode || next.board.reasoningEffort !== previous.board.reasoningEffort ||
        (next.view !== 'settings' && next.view !== 'workbench'))) {
      next = { ...next, checkoutOffer: undefined };
    }
    if (next.workspaceAccess && (next.workspaceAccess.workspace !== next.board.workspacePath ||
        next.phase !== 'ready' || next.setupReconfigure)) {
      next = { ...next, workspaceAccess: null };
    }
    if (next.paletteOpen && next.paletteMode === 'workers' &&
        (changedOwner || next.view !== 'workbench' || next.permissionPending || next.board.permissions.length ||
          next.questions.pending.length || next.secretRequests.pending.length)) {
      next = { ...next, paletteOpen: false };
    }
    if (next.snoozeDialog && (changedOwner || prior.view !== next.view || !next.preferences.snoozeTabs ||
        next.tabSectionDialog || sectionActionBlocked({ ...next, snoozeDialog: null }) ||
        (next.snoozeDialog.target && !sameSnoozeTarget(next, next.snoozeDialog.target)))) {
      next = { ...next, snoozeDialog: null };
    }
    if (prior.sessionUi.pinned !== next.sessionUi.pinned ||
        prior.sessionUi.pinFolders !== next.sessionUi.pinFolders ||
        prior.sessionUi.pinOrder !== next.sessionUi.pinOrder) pinRevision.current++;
    if (next.projectNameTarget && !ownsProjectName(next, next.projectNameTarget)) {
      next = { ...next, projectNameTarget: null };
    }
    if (next.pinFolderDialog && (changedOwner || prior.view !== next.view ||
        sectionActionBlocked({ ...next, pinFolderDialog: null }) || !pinDialogCurrent(next, next.pinFolderDialog))) {
      next = { ...next, pinFolderDialog: null };
    }
    if (next.tabSelection || next.tabSectionDialog) {
      const dialog = next.tabSectionDialog;
      const selection = next.tabSelection;
      if (changedOwner || prior.view !== next.view || prior.sessionScopeMode !== next.sessionScopeMode ||
          prior.preferences.interfaceLayout !== next.preferences.interfaceLayout || sectionActionBlocked(next) ||
          (dialog && (dialog.sections !== next.tabSections ||
            (!dialog.rename && !currentSectionSelection(next, dialog)))) ||
          (selection && (!currentSectionSelection(next, selection) ||
            (selection.surface === 'tabs' && selection.ids.some((id) =>
              !next.preferences.openTabs.some((tab) => tab.sessionId === id)))))) {
        next = { ...next, tabSelection: null, tabSectionDialog: null };
      }
    }
    if (next.workspaceAccessDialog && !ownsWorkspaceAccess(next, next.workspaceAccessDialog)) {
      next = { ...next, workspaceAccessDialog: null };
    }
    if (next.rejected && (next.rejected.activeSessionId === null
      ? !ownsRejectedDraft(next, next.rejected)
      : next.pendingDelete?.hiddenIds.includes(next.rejected.activeSessionId) ||
        workerParentId(next.board, next.rejected.activeSessionId) !== null)) {
      next = { ...next, rejected: null };
    }
    if (next.tabFailures.length && (next.tabFailures !== previous.tabFailures ||
        next.sessionUi !== previous.sessionUi || next.pendingDelete !== previous.pendingDelete ||
        next.preferences.openTabs !== previous.preferences.openTabs || next.overview !== previous.overview ||
        changedWorkspace || next.board.sessions !== previous.board.sessions ||
        next.board.activeSession !== previous.board.activeSession || next.board.busy !== previous.board.busy ||
        next.board.runningSessionIds !== previous.board.runningSessionIds ||
        next.board.runningSessionId !== previous.board.runningSessionId)) {
      // Subsequent project / overview refreshes can re-read the same
      // stale busy snapshot. Only a newly started turn supersedes a result.
      const started = runningSessionIdsForTabs(next.board);
      for (const id of runningSessionIdsForTabs(previous.board)) started.delete(id);
      const kept = changedWorkspace ? [] : retainTabFailures(
        next, next.tabFailures, started,
        previous.resyncing && !next.resyncing ? settlingFailures.current : undefined,
      );
      if (kept !== next.tabFailures) next = { ...next, tabFailures: kept };
    }
    if (next.backgroundTabs.length && (next.preferences.openTabs !== previous.preferences.openTabs ||
        next.board.activeSessionId !== previous.board.activeSessionId)) {
      const waiting = next.backgroundTabs.filter((row) => row.id !== next.board.activeSessionId &&
        next.preferences.openTabs.some((tab) => tab.id === row.tabId && tab.sessionId === row.id));
      if (waiting.length !== next.backgroundTabs.length) next = { ...next, backgroundTabs: waiting };
    }
    next = reconcileChatDock(previous, next);
    // A transient blocker or edit can disappear before the native reply.
    // Once interrupted, the queued keyboard switch must stay cancelled.
    const pending = keyboardTab.current;
    if (pending && next.pendingSessionId !== null && !pending.valid(next)) pending.load.cancel();
    if (changedOwner) lastAllowed.current = null;
    if (previous.board.permissions !== next.board.permissions) {
      for (const item of previous.board.permissions) {
        if (!next.board.permissions.includes(item)) {
          permissionReplies.retire(item.id);
          automaticReplies.current.get(item.id)?.sender.clear();
        }
      }
    }
    if (previous.secretRequests.pending !== next.secretRequests.pending) {
      for (const request of previous.secretRequests.pending) {
        if (!next.secretRequests.pending.includes(request)) {
          secretReplies.retire(request.id);
          if (secretClaim.current?.request === request) secretClaim.current = null;
        }
      }
      if (previous.secretRequests.pending[0] !== next.secretRequests.pending[0] && next.secretRequests.error) {
        next = { ...next, secretRequests: { ...next.secretRequests, error: null } };
      }
    }
    const head = next.phase === 'ready' && !next.setupReconfigure && !next.secretEditor
      ? next.secretRequests.pending[0] : undefined;
    const review = nextSecretReview(previous.secretReview, head,
      head ? permissionScope(next.board, head.session_id) : null,
      !!currentPermission(next.board.permissions), !!head && secretConflicts.has(head), secretRevision.current + 1);
    if (review !== next.secretReview) {
      if (secretProbe.current !== undefined) {
        clearTimeout(secretProbe.current);
        secretProbe.current = undefined;
        setCheckingSecret(null);
      }
      if (review) secretRevision.current = review.key;
      next = { ...next, secretReview: review };
    }
    if (next.phase !== 'ready' || next.setupReconfigure) {
      questionDrafts.clear();
      if (next.displayedQuestion) next = { ...next, displayedQuestion: null };
    } else if (previous.questions.pending.length || next.questions.pending.length) {
      const { pending, busyId, error } = next.questions;
      const prior = previous.displayedQuestion;
      const resolve = (id: string) => permissionScope(next.board, id);
      const sameChat = previous.view === 'workbench' && next.view === 'workbench' &&
        previous.board.activeSessionId === next.board.activeSessionId &&
        previous.board.workspacePath === next.board.workspacePath;
      // A new arrival must not interrupt an answer. Re-evaluate priority on
      // opening another chat or returning from a different view.
      const form = prior && sameChat && questionDrafts.get(prior);
      const editing = form && ownsQuestionForm(form, resolve(prior.session_id), next.board) &&
        (error || form.page?.drafts.some((draft) => draft.custom.length || draft.selected.length));
      const shown = questionForDisplay(pending, next.board, resolve, busyId, editing ? prior : null);
      questionDrafts.sync(pending, resolve, next.board, next.view === 'workbench', shown);
      if (shown !== next.displayedQuestion) {
        next = { ...next, displayedQuestion: shown, questions: error ? { ...next.questions, error: null } : next.questions };
      }
    }
    if (previous.questions.pending !== next.questions.pending) {
      for (const item of previous.questions.pending) {
        if (!next.questions.pending.includes(item)) questionReplies.retire(item.id);
      }
    }
    ref.current = next;
    setState(next);
    if (restore) {
      const pending = restore;
      queueMicrotask(() => {
        if (ref.current.selection === pending) void finishSelection(pending);
      });
    }
  }, []);
  // T39: effective shortcut hints follow the persisted keymap overrides so
  // tooltips, palette shortcuts and the Settings editor all agree with the
  // handler. Memoized on the overrides object so memoized children stay stable.
  const shortcuts = useMemo(
    () => shortcutHints(IS_MAC_PLATFORM, state.preferences.keymapOverrides),
    [state.preferences.keymapOverrides],
  );
  // T50: machine-readable aria-keyshortcuts (every effective chord, ARIA
  // tokens) for the shell buttons that advertise an editable shortcut. Built
  // from the same effective keymap so a rebind/unbind updates the attribute
  // and an unbound action omits it instead of advertising a stale default.
  const shortcutAriaMap = useMemo(
    () => shortcutAria(IS_MAC_PLATFORM, state.preferences.keymapOverrides),
    [state.preferences.keymapOverrides],
  );
  const currentKeymap = useMemo(
    () => effectiveKeymap(state.preferences.keymapOverrides, IS_MAC_PLATFORM),
    [state.preferences.keymapOverrides],
  );
  // App updates the live snapshot before React commits. A shortcut in that
  // gap must follow the new bindings, including explicit unbinds.
  function keymapFor(cur: AppState) {
    const overrides = cur.preferences.keymapOverrides;
    return overrides === state.preferences.keymapOverrides
      ? currentKeymap : effectiveKeymap(overrides, IS_MAC_PLATFORM);
  }

  // xterm yields only the configured terminal panel shortcuts to the app.
  const createTerminalRef = useRef<((workspace: string) => void) | null>(null);
  const terminalPanelChords = useMemo(
    () => {
      const { bindings } = currentKeymap;
      return [...bindings.toggleTerminal, ...bindings.newTerminal];
    },
    [currentKeymap],
  );

  // T34: staged attachments belong to the thread they were attached to and live in
  // memory only. Switching sessions/tabs clears them so an image staged for
  // one thread can never be sent into another; a reload loses them by design.
  const attachFileRef = useRef<(() => Promise<void>) | null>(null);
  const attachReferenceRef = useRef<((anchor: HTMLElement | null) => boolean) | null>(null);

  // Wait for the palette to unmount. The composer has no attachment
  // authority while another modal owns the keyboard.
  useLayoutEffect(() => {
    const request = state.paletteReference;
    if (request?.phase !== 'launch' || ref.current.paletteReference !== request) return;
    update((s) => ({ ...s, paletteReference: undefined }));
    if (document.hidden || document.querySelector('[aria-modal="true"]')) return;
    if (!attachReferenceRef.current?.(request.anchor)) restoreShellFocus(request.anchor);
  }, [state.paletteReference, update]);

  // T46: quote cards belong to the thread they were captured in and live in
  // memory only (same per-session containment as pending attachments). Switching
  // sessions/tabs clears them so a quote can never ride along into another
  // thread; a reload loses the cards by design while the raw draft persists.
  const quoteSeqRef = useRef(0);

  const savedFileTabs = useRef(state.fileTabs);
  useEffect(() => {
    if (savedFileTabs.current === state.fileTabs) return;
    savedFileTabs.current = state.fileTabs;
    saveFileTabs(state.fileTabs);
  }, [state.fileTabs]);

  const sourceStore = useSourceCommentStorage(
    state.sourceComments, () => ref.current.sourceComments,
    sourceComments => update(s => ({ ...s, sourceComments })), message => pushToast('warning', message),
  );

  // --- Composer drafts + prompt history store (T18) -----------------------
  // Loaded once synchronously at mount so the first session switch / reload
  // can restore the right draft; every write is defensive (see lib/drafts).
  const draftsRef = useRef<DraftMap>({});
  const [composerScroll] = useState(() => new ComposerScroll((workspace, session) =>
    session === null ? draftAt(draftBookRef.current, workspace)?.text ?? '' :
      draftForSessionId(draftsRef.current, session)));
  const promptHistoryRef = useRef<string[]>([]);
  const draftsLoadedRef = useRef(false);
  // T66: the draft map lives in a ref for async handlers; this revision bumps
  // whenever it changes so the Inbox Drafts group re-renders (including when a
  // draft is cleared by send/switch or migrated off the new-thread bucket).
  const [draftsRevision, setDraftsRevision] = useState(0);
  if (!draftsLoadedRef.current) {
    draftsLoadedRef.current = true;
    draftsRef.current = withoutPending(loadDrafts());
    promptHistoryRef.current = loadPromptHistory();
  }

  /** Save/clear the draft for one session (`null` = the new-thread bucket). */
  function persistDraftForSession(sessionId: string | null, value: string): void {
    if (value.length > MAX_DRAFT_LENGTH || isPrivateCommand(value)) return;
    const current = draftsRef.current;
    if (sessionId === null) {
      if (value === (current.new ?? '')) return;
      draftsRef.current = projectPending(current, value || undefined);
      rememberDraft({ text: value });
    } else {
      const named = withoutPending(current);
      const next = setDraftEntry(named, draftStorageKey(sessionId), value);
      if (next === named) return;
      composerScroll.forget(ref.current.board.workspacePath, sessionId);
      draftsRef.current = projectPending(next, current.new);
      saveDrafts(next);
    }
    setDraftsRevision((revision) => revision + 1);
  }

  /** The saved composer draft for a session (or the new-thread bucket). */
  function draftForSession(sessionId: string | null): string {
    return draftForSessionId(draftsRef.current, sessionId);
  }

  const [archiveSync] = useState(() => new ArchiveSync(
    () => getSessionArchives(),
    (id, archived) => setSessionArchived(id, archived),
  ));
  const pruneDoneRef = useRef(false);
  const emptySessionsSeqRef = useRef(0);

  // The active project's pending queue is projected into 'new' only in memory.
  const [queues, setQueues] = useState<QueueStore>(() => withoutPending(loadQueueStore()));
  const queuesRef = useRef<QueueStore>(queues);
  const commitQueues = useCallback((next: QueueStore, persist = true) => {
    if (next === queuesRef.current) return true;
    const previous = queuesRef.current;
    queuesRef.current = next;
    setQueues(next);
    if (next.new !== previous.new) {
      rememberDraft({ queue: next.new, held: heldQueuesRef.current.has(NEW_THREAD_QUEUE_KEY) || undefined });
    }
    return persist && saveQueueStore(withoutPending(next));
  }, []);
  // Buckets whose auto-drain was suspended by an explicit Stop/cancel. A
  // manual Send next / Alt+Enter (or a new direct send) resumes them.
  const heldQueuesRef = useRef<Set<string>>(new Set());
  const [queueSteers, setQueueSteers] = useState<ReadonlyMap<string, QueueSteer>>(() => new Map());
  const queueSteersRef = useRef(queueSteers);
  useLayoutEffect(() => () => { queueSteersRef.current = new Map(); }, []);
  // Set by an eligible `turn_finished`; consumed only once the follow-up
  // resync has settled the workspace (busy false, active session confirmed).
  const pendingDrainRef = useRef<{
    sessionId: string;
    reason: string;
    attempts: number;
    awaitingAdoption: boolean;
  } | null>(null);
  const drainTimerRef = useRef<number | null>(null);
  /** One queued send at a time. Reserve that bucket's removed head until
   * admission succeeds so a failed send can never evict another prompt. */
  const drainingRef = useRef<string | null>(null);
  /** T70: hidden sessions whose queue auto-drain RPC is in flight. */
  const hiddenDrainInFlightRef = useRef<Set<string>>(new Set());

  /**
   * T23: once a new-thread prompt is adopted by a freshly created session,
   * move the remaining `new` bucket follow-ups, any draft typed while the send
   * was in flight, and a held-queue flag onto that session's keys so nothing
   * bleeds between threads. Returns how many queued prompts were migrated.
   */
  function migrateNewThreadData(sessionId: string, destination?: QueueTarget): number {
    const current = ref.current;
    const toDraftKey = draftStorageKey(sessionId);
    const newDraftKey = draftStorageKey(null);
    // The composer draft in memory belongs to the new thread only while no
    // session (or this freshly created session, confirmed by `send_prompt`)
    // is active. If the user switched away meanwhile, preserve the saved `new`
    // draft from the store instead of copying another thread's draft.
    const belongsHere =
      current.board.activeSessionId === null || current.board.activeSessionId === sessionId;
    const savedNewDraft = draftsRef.current[newDraftKey] ?? '';
    const draftToKeep = belongsHere ? current.draft : savedNewDraft;
    let movedDraft = clearDraftEntry(draftsRef.current, newDraftKey);
    if (draftToKeep.length > 0) {
      movedDraft = setDraftEntry(movedDraft, toDraftKey, draftToKeep);
    }
    if (movedDraft !== draftsRef.current) {
      composerScroll.forget(current.board.workspacePath, sessionId);
      draftsRef.current = movedDraft;
      saveDrafts(withoutPending(movedDraft));
      setDraftsRevision((revision) => revision + 1);
    }
    const migrated = migrateNewThreadQueue(queuesRef.current, sessionId, destination);
    if (migrated.store !== queuesRef.current) commitQueues(migrated.store);
    if (heldQueuesRef.current.delete(NEW_THREAD_QUEUE_KEY)) {
      heldQueuesRef.current.add(queueStorageKey(sessionId));
    }
    // T60: an access mode chosen on the empty new-thread composer follows the
    // first adopted session (so the choice applies to that chat, and never
    // leaks to a different chat opened later).
    const adoptedAccess = adoptNewChatAccessMode(ref.current.accessModes, sessionId);
    if (belongsHere) {
      const fileTabs = adoptDraftFiles(current.fileTabs, current.board.workspacePath, sessionId);
      if (fileTabs !== current.fileTabs) update((s) => ({ ...s, fileTabs }));
    }
    if (adoptedAccess.modes !== ref.current.accessModes) {
      saveAccessModes(withoutPending(adoptedAccess.modes));
      update((s) => ({ ...s, accessModes: adoptedAccess.modes }));
    }
    // T71: the draft is now a real session — its intent record is obsolete
    // (the session row replaces the "New thread" draft row).
    rememberDraft({ text: undefined, queue: undefined, choice: undefined, access: undefined, held: undefined });
    return migrated.moved;
  }

  // A handoff or automatic resume has no local send receipt. Resolve it once
  // when it reaches the displayed workbench. Neither submit nor rejection
  // looks up a replacement turn.
  useEffect(() => {
    const slot = state.board.steering;
    if (slot?.kind !== 'recover' || state.phase !== 'ready' || state.view !== 'workbench') return;
    const owner = steerOwner(state.board);
    if (!owner) return;
    let disposed = false;
    const settle = (id: string | null) => {
      if (disposed) return;
      update((s) => {
        if (s.composerOwner !== state.composerOwner || s.preferences.activeTabId !== state.preferences.activeTabId ||
            s.board.modelId !== state.board.modelId || s.board.agent !== state.board.agent ||
            s.board.mode !== state.board.mode || s.view !== 'workbench') return s;
        const board = resolveSteer(s.board, slot, owner, id);
        return board === s.board ? s : { ...s, board };
      });
    };
    void currentSteerTurn(owner).then(settle, () => settle(null));
    return () => { disposed = true; };
  }, [state.board.steering, state.phase, state.view, update]);

  /** All displayed sends, including queued commands, use this same ownership check. */
  async function sendDisplayed(board: WorkbenchState, ...args: Parameters<typeof sendPrompt>) {
    // Child commands have no optimistic parent run. Steers, paired chat
    // sends and background drains also never enter this admission window.
    const ticket = args[2]?.subtask ? null : new PendingStop(ref.current.board);
    const slot = ref.current.board.steering;
    if (ticket) pendingStop.current = ticket;
    try {
      const first = board.activeSessionId === null;
      const result = first
        ? await sendFirst(board, () => sendPrompt(...args))
        : { ...await sendPrompt(...args), migrated: 0, confirmed: true };
      if (!first) {
        // A late reply for an existing session must not adopt a newer empty draft.
        update((s) => s.board.activeSessionId === null ? s
          : { ...s, board: adoptSentSession(s.board, result.session_id) });
      }
      if (ticket && !ticket.requested && slot?.kind === 'sending' && result.confirmed) {
        const created = first ? result.created_session_at : board.activeSession?.created_at;
        if (created !== undefined && (first || result.session_id === board.activeSessionId)) {
          const owner = { workspace_path: board.workspacePath, session_id: result.session_id, created_at: created };
          update((s) => {
            if (!ticket.visible(s.board, result.session_id)) return s;
            const next = resolveSteer(s.board, slot, owner, result.turn_id);
            return next === s.board ? s : { ...s, board: next };
          });
        }
      }
      if (ticket?.requested) {
        const id = result.session_id;
        const owned = first ? result.confirmed : id === ticket.session;
        if (owned) heldQueuesRef.current.add(queueStorageKey(id));
        if (ticket.consume() && owned && result.turn_id) {
          void stopAccepted(ticket, id, result.turn_id);
        } else {
          releasePendingStop(ticket, owned ? id : ticket.session);
        }
      }
      return { ...result, stopped: ticket?.requested === true };
    } finally {
      ticket?.discard();
      if (pendingStop.current === ticket) pendingStop.current = null;
    }
  }

  /** Only the host receipt can attach the early stream and parked draft to a new root. */
  async function sendFirst(
    board: WorkbenchState, send: () => Promise<SendPromptResult>,
    goal?: { entry: GoalSession; objective: string; createdAt: number },
  ) {
    if (firstSendRef.current) throw new Error('Wait for the first message to finish sending.');
    const first: FirstSend = {
      workspace: board.workspacePath, mode: ref.current.accessModes[NEW_CHAT_ACCESS_KEY],
      known: new Set([...board.sessions.map((session) => session.id), ...runningSessionIdsOf(board)]),
      replaced: false, early: [], needsSync: false,
    };
    const checkout = checkoutIntent(ref.current);
    firstSendRef.current = first;
    try {
      const result = await send();
      const id = result.session_id;
      const confirmed = first.workspace && result.created_workspace === first.workspace &&
        id && id !== NEW_CHAT_ACCESS_KEY && !first.known.has(id) && !first.handoffs?.has(id) &&
        matchesFirstSend(result, ref.current.board, first.early, goal?.createdAt);
      firstSendRef.current = null;
      if (!confirmed) {
        // An old host, a stale displayed session or a conflicting child id
        // cannot authorize moving the draft's permissions. Refresh from disk.
        void resync();
        return { ...result, migrated: 0, confirmed: false };
      }
      const destination = queueTarget(first.workspace, id, result.created_session_at ?? goal?.createdAt);
      if (first.replaced) {
        if (first.mode && ref.current.accessModes[id] === undefined) applyAccessMode(id, first.mode);
        // A later send reply may adopt only its own unchanged parked draft.
        // The incoming project's pending bucket must stay byte-for-byte intact.
        const parked = first.parked;
        if (parked && ref.current.board.workspacePath !== first.workspace &&
            draftAt(draftBookRef.current, first.workspace) === parked) {
          if (parked.text) persistDraftForSession(id, parked.text);
          if (parked.queue) {
            const previous = queuesRef.current;
            const moved = migrateNewThreadQueue(projectPending(previous, parked.queue), id, destination);
            commitQueues(projectPending(moved.store, previous.new));
          }
          rememberDraft({ text: undefined, choice: undefined, queue: undefined, access: undefined }, first.workspace);
        }
        return { ...result, migrated: 0, confirmed: true };
      }
      if (goal && !sameGoalTarget(goal.entry.target, goalTarget(ref.current.board))) {
        return { ...result, migrated: 0, confirmed: true };
      }
      // Review and cancellation leave the composer and chat untouched. A goal
      // receives its local turn only after the native transaction succeeds.
      update((s) => ({
        ...s,
        ...(goal ? {
          draft: restoredGoalDraft(goal.entry, s.draft), historyCursor: null, historyDraft: '',
          goalSession: null, goalRevision: s.goalRevision + 1, focusSignal: s.focusSignal + 1,
        } : {}),
        // A later SessionCreated or bootstrap must see the same generation,
        // including when files have already been staged for a follow-up.
        board: goal
          ? adoptSentSession(beginOptimisticTurn(s.board, goal.objective), id, goal.createdAt)
          : adoptSentSession(s.board, id, result.created_session_at),
        chatDocks: adoptDraftDock(s.chatDocks, first.workspace, id),
        sourceComments: adoptSourceComments(s.sourceComments, first.workspace, id),
      }));
      const migrated = migrateNewThreadData(id, destination);
      void rememberCheckout(checkout, first.workspace);
      // Only the confirmed root's early stream may fill this turn. An early
      // permission was already shown and is never auto-approved retroactively.
      for (const event of first.early) {
        if ('session_id' in event && event.session_id === id) handleAgentEvent(event, 'buffered');
      }
      if (first.needsSync) void resync();
      return { ...result, migrated, confirmed: true };
    } finally {
      if (firstSendRef.current === first) firstSendRef.current = null;
    }
  }

  // --- DOM / bookkeeping refs ---------------------------------------------
  // Window focus is tracked from window focus/blur events (not just
  // document.hasFocus at send time) so unfocused desktop notifications and
  // sounds behave predictably; initial state reflects the real window.
  const windowFocusedRef = useRef(
    typeof document === 'undefined' ? true : document.hasFocus(),
  );
  const wasEmptyThreadRef = useRef(false);
  const lastErrorNotifyAtRef = useRef(0);
  const scrollerRef = useRef<HTMLDivElement>(null);
  const promptCursor = useRef<PromptCursor | null>(null);
  const messageNavFocus = useRef<HTMLElement | null>(null);
  const artifactFocus = useRef<HTMLElement | null>(null);
  const jobsFocus = useRef<HTMLElement | null>(null);
  const jobsTrigger = useRef<HTMLButtonElement | null>(null);
  const jobsMounted = useRef(true);
  const pendingStops = useRef(new Set<string>());
  const pendingExports = useRef(new Set<string>());
  const revokeJobCopy = useCallback(() => {
    const review = ref.current.sessionJobs;
    if (!review?.copy) return;
    const sessionJobs = interruptJobCopy(review);
    if (sessionJobs !== review) update((s) => ({ ...s, sessionJobs }));
  }, [update]);
  const jobCopy = state.sessionJobs?.copy;
  useLayoutEffect(() => {
    if (jobCopy?.phase !== 'ready') return;
    const timer = window.setTimeout(() => {
      if (ref.current.sessionJobs?.copy === jobCopy) revokeJobCopy();
    }, Math.max(0, jobCopy.expires - Date.now()));
    return () => window.clearTimeout(timer);
  }, [jobCopy, revokeJobCopy]);
  useLayoutEffect(() => {
    jobsMounted.current = true;
    // Listen across the whole mount. Focus may leave between dispatching
    // the check and React committing its first busy state.
    const outside = (event: FocusEvent) => {
      const cur = ref.current;
      if (cur.sessionJobs?.copy && !currentPermission(cur.board.permissions) && event.target instanceof Element &&
          event.target !== document.body && !event.target.closest('.session-jobs')) revokeJobCopy();
    };
    window.addEventListener('pagehide', revokeJobCopy);
    window.addEventListener('blur', revokeJobCopy);
    document.addEventListener('visibilitychange', revokeJobCopy);
    document.addEventListener('focusin', outside);
    return () => {
      jobsMounted.current = false;
      window.removeEventListener('pagehide', revokeJobCopy);
      window.removeEventListener('blur', revokeJobCopy);
      document.removeEventListener('visibilitychange', revokeJobCopy);
      document.removeEventListener('focusin', outside);
    };
  }, [revokeJobCopy]);
  const diagnosticsFocus = useRef<HTMLElement | null>(null);
  const usageFocus = useRef<HTMLElement | null>(null);
  const scrollContentRef = useRef<HTMLDivElement>(null);
  // T17 find / Quick Open / file viewer focus + request bookkeeping.
  const findInputRef = useRef<HTMLInputElement>(null);
  const focusReturnTicket = useRef(0);
  useLayoutEffect(() => () => { focusReturnTicket.current += 1; }, []);
  const findReturnFocusRef = useRef<HTMLElement | null>(null);
  const quickOpenReturnFocusRef = useRef<HTMLElement | null>(null);
  const fileViewerReturnFocusRef = useRef<HTMLElement | null>(null);
  const panelOrigins = useRef<Partial<Record<Panel, PanelOrigin>>>({});
  const reviewTriggerRef = useRef<HTMLButtonElement | null>(null);
  const browserTriggerRef = useRef<HTMLButtonElement | null>(null);
  const reviewWasBusyRef = useRef(false);
  const fileViewerRequestRef = useRef(0);
  const pendingSource = useRef<{ workspace: string; path: string; changed: boolean } | null>(null);
  const filePositions = useRef(new Map<string, FilePosition>());
  // T105: debounce scheduler for `workspace-files-changed` matches. Created once;
  // the callbacks read the latest state through `ref` and re-check both the
  // workspace and that the surface is still open before bumping a signal.
  const watchSchedulerRef = useRef<WorkspaceWatchScheduler | null>(null);
  if (watchSchedulerRef.current === null) {
    watchSchedulerRef.current = createWorkspaceWatchScheduler({
      onViewerMatch: (kind, workspace) => {
        const cur = ref.current;
        if (cur.board.workspacePath !== workspace) return;
        if (cur.view !== 'workbench' || !cur.fileViewerOpen || cur.fileViewerPath.length === 0) {
          return;
        }
        update((s) => ({
          ...s,
          fileViewerWatch: { seq: s.fileViewerWatch.seq + 1, kind },
        }));
      },
      onSurfaceRefresh: (surface, workspace) => {
        const cur = ref.current;
        if (cur.board.workspacePath !== workspace) return;
        if (surface === 'tree') {
          if (cur.view !== 'workbench' || !dockTabOpen(cur.workspaceDock, 'files')) return;
          update((s) => ({ ...s, filesWatchTick: s.filesWatchTick + 1 }));
        } else if (surface === 'quickOpen') {
          if (!cur.quickOpenOpen) return;
          update((s) => ({ ...s, quickOpenWatchTick: s.quickOpenWatchTick + 1 }));
        } else {
          if (!cur.paletteOpen) return;
          update((s) => ({ ...s, paletteWatchTick: s.paletteWatchTick + 1 }));
        }
      },
    });
  }
  const filesButtonRef = useRef<HTMLButtonElement | null>(null);
  /** T72: Inspector's dock trigger + the single dock toggle (focus restore). */
  const inspectorTriggerRef = useRef<HTMLButtonElement | null>(null);
  const dockToggleRef = useRef<HTMLButtonElement | null>(null);
  const reducedMotionRef = useRef(false);
  const lastTurnCountRef = useRef(0);
  const lastSessionKeyRef = useRef<string | null>(null);
  /** A one-shot in-place submit has already accounted for this exact
   * append. Advance the reader's count before the scroll effect observes
   * the new turn. No mode survives to a later request or a different chat. */
  function followAfterSubmit(s: AppState, inPlace = false, next: WorkbenchState = s.board) {
    if (inPlace) {
      if (sameComposerOrigin(s.board, next) && lastSessionKeyRef.current === (next.activeSessionId ?? '')) {
        lastTurnCountRef.current = next.turns.length;
      }
      return {};
    }
    return s.preferences.scrollToBottomOnSubmit ? { followLatest: true, showJump: false } : {};
  }
  const lastResyncAtRef = useRef(0);
  const lastMoveRequest = useRef<string | null>(null);
  const handoffRevision = useRef(0);
  const resyncInFlightRef = useRef(false);
  const resyncQueuedRef = useRef(false);
  /** T63: synchronous guard so a double-click/double-Enter cannot start two sends. */
  const sendInFlightRef = useRef(false);
  const lastPermissionIdRef = useRef<string | null>(null);
  const toastStackRef = useRef<HTMLDivElement>(null);
  const toastSeqRef = useRef(0);
  const toastTimersRef = useRef<Map<number, number>>(new Map());
  // A receipt has authority only in this process and in its own notification.
  // Retain a short replay guard even after the action is consumed.
  const windowToasts = useRef(new Map<string, number | null>());
  /** T31: toast id of the open session-deleted Undo toast (dismissed on commit/undo). */
  const undoToastIdRef = useRef<number | null>(null);
  /** T31: the pending delete controller (one 8 s undo window at a time). */
  const pendingDeleteControllerRef = useRef<PendingDeleteController | null>(null);
  /** T74: quiet auto-accept sender (shared failure coalescing across requests). */
  // Explicit goal launches always keep permission prompts manual, including
  // for children and background tabs. The native engine also enforces this
  // when a reloaded page no longer has the launch in memory.
  const manualGoals = useRef(new Set<string>());
  const goalDrafts = useRef(new Map<string, { command?: string; objective: string }>());
  const autoAcceptControllerRef = useRef<AutoAcceptController | null>(null);
  /**
   * T31: session id for which we navigated to Home because deleting the active
   * thread left no fallback. Its commit snapshot then lands the new-thread
   * state and returns to the workbench; failure/undo returns there too.
   */
  const pendingDeleteHomeRef = useRef<string | null>(null);
  const reopeningTabRef = useRef<OpenTab | null>(null);
  const deltaCoalescerRef = useRef<DeltaCoalescer | null>(null);
  /** Element focused before the model picker opened (restored on dismiss). */
  const modelPickerReturnFocusRef = useRef<HTMLElement | null>(null);
  /**
   * T56/T70: live views of background **running** sessions captured when the
   * user switches away from them, keyed by session id. Live events for each
   * background session keep updating its own cache while another session is
   * displayed; returning merges it with the persisted transcript (no duplicate
   * messages) so in-flight streaming and the final stop notice are not lost.
   * Multiple concurrent sessions can each keep a cache at once.
   */
  const hiddenRunningRef = useRef<
    Map<string, { sessionId: string; workspacePath: string; board: WorkbenchState; handoffOnly?: boolean }>
  >(new Map());
  /** T56: bounded retry when a background-finish resync races the turn task. */
  const backgroundResyncTimerRef = useRef<number | null>(null);

  // Handlers registered once on mount read the latest closures through this
  // ref (same pattern as the template apps' store actions).
  const actionsRef = useRef({
    loadInitial,
    refreshAppVersion,
    handleOpenHome,
    handleOpenSearch,
    refreshHomeOverview,
    openProjectSwitcherContextMenu,
    handleAgentEvent,
    handleQuestionAsked,
    handleQuestionResolved,
    handleSecretRequested,
    handleSecretResolved,
    handleMcpAuthEvent,
    handleMcpCatalogEvent,
    handleWorkspaceFilesChanged,
    handleWindowFocus,
    handleUpdateProgress,
    handleKeydown,
    handleForkFromMessage,
    handleRewindToMessage,
    reviewRequestDraft,
    openSessionLink,
    openSessionChipMenu,
  });

  // An editor installed under the workspace cannot be launched on Windows.
  // Forget the old workspace's choices even if the new probe fails.
  useEffect(() => {
    if (state.phase !== 'ready') return;
    let cancelled = false;
    update((current) => ({ ...current, openInEditors: [...FALLBACK_OPEN_IN_EDITORS] }));
    void listOpenInEditors(true)
      .then((editors) => {
        if (cancelled || editors.length === 0) return;
        update((current) => ({ ...current, openInEditors: editors }));
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [state.phase, state.board.workspacePath, update]);

  // --- Toasts --------------------------------------------------------------
  /**
   * Push one toast. T31: optional inline action (Undo) and `duration: null` for
   * a caller-managed toast; the session undo toast's lifetime is owned by the
   * pending-delete controller so the Undo button is available for exactly the
   * 8 s window.
   */
  function pushToast(
    kind: ToastKind,
    text: string,
    options: { action?: ToastAction; duration?: number | null; modelSwitch?: boolean } = {},
  ): number {
    const id = (toastSeqRef.current += 1);
    update((s) => ({
      ...s,
      toasts: [
        ...s.toasts,
        { id, kind, text, action: options.action, modelSwitch: options.modelSwitch },
      ],
    }));
    const duration = options.duration === undefined ? 4800 : options.duration;
    if (duration !== null) {
      const timer = window.setTimeout(() => {
        toastTimersRef.current.delete(id);
        update((s) => ({ ...s, toasts: s.toasts.filter((toast) => toast.id !== id) }));
      }, duration);
      toastTimersRef.current.set(id, timer);
    }
    return id;
  }

  // A confirmation must not cover the control needed to change the
  // model again or outlive the next deliberate choice.
  function dismissModelNotice() {
    for (const toast of ref.current.toasts) {
      if (toast.modelSwitch) dismissToast(toast.id);
    }
  }

  function dismissToast(id: number) {
    const timer = toastTimersRef.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      toastTimersRef.current.delete(id);
    }
    update((s) => ({ ...s, toasts: s.toasts.filter((toast) => toast.id !== id) }));
  }

  /**
   * T31 undoable delete: lazily created once so the hooks always see the
   * latest closures. `onArm` hides the tree + raises the Undo toast, `onCommit`
   * calls the real `delete_session` when the 8 s window closes (or is flushed
   * before a workspace switch), `onUndo` restores with no backend delete.
   */
  function getPendingDeleteController(): PendingDeleteController {
    if (pendingDeleteControllerRef.current === null) {
      pendingDeleteControllerRef.current = createPendingDeleteController({
        onArm: (entry) => {
          update((s) => ({
            ...s,
            pendingDelete: entry,
            deleteTarget: null,
            deleting: false,
            deleteError: null,
            sessionMenu: null,
            projectMenuAnchor: null,
          }));
          undoToastIdRef.current = pushToast('success', SESSION_DELETED_TOAST, {
            action: {
              label: DELETE_UNDO_LABEL,
              ariaLabel: 'Undo delete session',
              onClick: () => {
                void getPendingDeleteController().undo();
              },
            },
            duration: null,
          });
        },
        onDismiss: () => {
          const id = undoToastIdRef.current;
          undoToastIdRef.current = null;
          if (id !== null) dismissToast(id);
        },
        onCommit: (entry) => commitPendingDelete(entry),
        onUndo: (entry) => undoPendingDelete(entry),
      });
    }
    return pendingDeleteControllerRef.current;
  }

  /**
   * T74: lazily created quiet auto-accept sender. Auto-accepted permissions
   * send `allow` once with no toast, chime or OS notification; the composer's
   * Access badge is the indicator. Only an IPC failure toasts (once per burst
   * of overlapping requests), so turn-on Accept all stays silent per action.
   */
  function getAutoAcceptController(): AutoAcceptController {
    if (autoAcceptControllerRef.current === null) {
      autoAcceptControllerRef.current = createAutoAcceptController({
        reply: async (id, decision) => {
          try {
            return await replyPermission(id, decision, true);
          } catch (error) {
            if (!automaticReplies.current.has(id) || permissionReplies.retired(id)) return false;
            throw error;
          }
        },
        toast: (kind, text) => pushToast(kind, text),
      });
    }
    return autoAcceptControllerRef.current;
  }

  /** Commit any open undo window now (used before switching workspaces). */
  async function flushPendingDelete(): Promise<void> {
    await pendingDeleteControllerRef.current?.flush();
  }

  // --- Resync (bootstrap is the source of truth after a turn / reconnect) --
  async function resync(preserveDisplay = false): Promise<void> {
    await syncWorkspace(preserveDisplay, false);
  }

  async function syncWorkspace(preserveDisplay: boolean, reload: boolean, safeFailure?: string): Promise<boolean> {
    if (ref.current.phase !== 'ready') return false;
    // Apply any buffered streaming deltas before bootstrap replaces the board.
    flushPendingDeltas();
    if (resyncInFlightRef.current) {
      resyncQueuedRef.current = true;
      return false;
    }
    resyncInFlightRef.current = true;
    const beforeHandoff = handoffRevision.current;
    const beforeRefresh = ref.current;
    const origin = beforeRefresh.board;
    const keepPromptFocus = document.activeElement?.matches('textarea.composer-input') === true;
    let resyncOk = true;
    let applied = false;
    update((s) => ({ ...s, resyncing: true, keepPromptFocus }));
    try {
      const snapshot = reload
        ? await reloadWorkspace(effortOwner(origin).target)
        : await bootstrap();
      const nextSessionId = snapshot.session?.id ?? null;
      update((s) => {
        if (handoffRevision.current !== beforeHandoff) {
          // A snapshot requested before admission cannot retire the new stream.
          resyncQueuedRef.current = true;
          return { ...s, resyncing: false };
        }
        if (preserveDisplay && (!sameComposerOrigin(origin, s.board) ||
            origin.workspacePath !== snapshot.workspace_path || origin.activeSessionId !== nextSessionId)) {
          return { ...s, resyncing: false };
        }
        const switched = s.board.activeSessionId !== nextSessionId;
        const nextBoard = stateFromSnapshot(snapshot, s.board);
        applied = true;
        return {
          ...s,
          board: nextBoard,
          // T78: drop "Stopping…" markers for sessions no longer running.
          stoppingSessionIds: reconcileStoppingSessions(
            s.stoppingSessionIds,
            runningSessionIdsOf(nextBoard),
          ),
          resyncing: false,
          ...(switched
            ? { draft: draftForSession(nextSessionId), historyCursor: null, historyDraft: '' }
            : null),
        };
      });
      if (applied && snapshot.proposed_move) {
        showMoveProposal(snapshot.proposed_move, beforeRefresh);
      }
      lastResyncAtRef.current = Date.now();
      void refreshProjects(true);
      void refreshHomeOverview(true);
    } catch (reason) {
      resyncOk = false;
      update((s) => ({
        ...s,
        board: pushAlert(
          s.board,
          'error',
          safeFailure ?? `Could not refresh the workspace state: ${describeError(reason)}`,
        ),
        resyncing: false,
      }));
    } finally {
      resyncInFlightRef.current = false;
    }
    if (resyncQueuedRef.current) {
      resyncQueuedRef.current = false;
      const settled = await syncWorkspace(
        preserveDisplay || handoffRevision.current !== beforeHandoff, false, safeFailure,
      );
      return resyncOk && applied && settled;
    }
    // T23: auto-drain only after bootstrap has settled the workspace, never
    // against a half-updated snapshot. If the refresh failed, the queue stays
    // visible for the user to resume rather than sending blind.
    if (resyncOk) {
      settleAutoDrain();
    } else {
      pendingDrainRef.current = null;
      clearDrainTimer();
    }
    return resyncOk && applied;
  }

  /**
   * T56: resync after a turn finished in a background session. `turn_finished`
   * is emitted just before the spawned turn task clears `busy`, so the first
   * bootstrap can still report the finished session as running; retry once
   * shortly after so the running indicator and the notice clear promptly.
   */
  async function resyncAfterBackgroundFinish(sessionId: string) {
    const first = firstSendRef.current;
    if (first && ref.current.board.activeSessionId === null) {
      // The host may already have created our root. Only the pending send's
      // reply can adopt it and transfer the draft, so defer this refresh.
      first.needsSync = true;
      return;
    }
    // Only the first refresh can still observe the just-finished turn as
    // busy. Keep this exact failure through it, never a later admission.
    const failure = ref.current.tabFailures.find((item) => item.sessionId === sessionId);
    if (failure) settlingFailures.current.add(failure);
    try { await resync(true); }
    finally { if (failure) settlingFailures.current.delete(failure); }
    const cur = ref.current;
    if (cur.phase !== 'ready' || !runningSessionIdsOf(cur.board).includes(sessionId)) return;
    if (backgroundResyncTimerRef.current !== null) {
      window.clearTimeout(backgroundResyncTimerRef.current);
    }
    backgroundResyncTimerRef.current = window.setTimeout(() => {
      backgroundResyncTimerRef.current = null;
      const now = ref.current;
      if (now.phase === 'ready' && runningSessionIdsOf(now.board).includes(sessionId)) {
        void resync(true);
      }
    }, 160);
  }

  // --- Queued follow-ups orchestration (T23) -------------------------------
  function clearDrainTimer() {
    if (drainTimerRef.current !== null) {
      window.clearTimeout(drainTimerRef.current);
      drainTimerRef.current = null;
    }
  }

  /**
   * Retry a post-turn resync when bootstrap raced the spawned turn task that
   * clears `busy` right after emitting `turn_finished`.
   */
  function scheduleDrainRetry(delay: number) {
    clearDrainTimer();
    drainTimerRef.current = window.setTimeout(() => {
      drainTimerRef.current = null;
      if (pendingDrainRef.current === null) return;
      // A resync already in flight settles the drain when it finishes.
      if (ref.current.resyncing) return;
      void resync();
    }, delay);
  }

  /**
   * Consume a pending auto-drain once the workspace has settled: the finished
   * turn must belong to the active session, no manual Stop may be holding the
   * queue, the workspace must be idle and a prompt must be waiting. When
   * bootstrap still reports busy (the turn task clears `busy` just after
   * emitting `turn_finished`) the resync is retried a bounded number of times;
   * after that the queue stays visible for the user to resume manually.
   */
  function settleAutoDrain() {
    const pending = pendingDrainRef.current;
    if (pending === null || drainingRef.current) return;
    const cur = ref.current;
    if (cur.phase !== 'ready') return;
    if (cur.pendingSessionId !== null || workerParentId(cur.board) !== null) {
      // A session switch is in flight or a worker is displayed; never auto-send into the old thread.
      pendingDrainRef.current = null;
      clearDrainTimer();
      return;
    }
    const bucket = queueStorageKey(pending.sessionId);
    if (heldQueuesRef.current.has(bucket)) {
      pendingDrainRef.current = null;
      clearDrainTimer();
      return;
    }
    if (cur.board.activeSessionId !== pending.sessionId) {
      // A new-thread send may not have adopted its session yet: wait briefly.
      if (
        cur.board.activeSessionId === null &&
        (cur.board.busy || pending.awaitingAdoption)
      ) {
        if (pending.attempts >= 12) {
          pendingDrainRef.current = null;
          clearDrainTimer();
          return;
        }
        pending.attempts += 1;
        scheduleDrainRetry(120);
        return;
      }
      // The user switched threads: never send another session's prompt here.
      pendingDrainRef.current = null;
      clearDrainTimer();
      return;
    }
    if (cur.resyncing) return; // the in-flight resync settles again when done
    if (cur.board.cancelling) {
      pendingDrainRef.current = null;
      clearDrainTimer();
      return;
    }
    if (cur.board.busy) {
      if (pending.attempts >= 12) {
        pendingDrainRef.current = null;
        clearDrainTimer();
        return;
      }
      pending.attempts += 1;
      scheduleDrainRetry(150);
      return;
    }
    if (currentPermission(cur.board.permissions) !== null) return;
    const queued = queueForSession(queuesRef.current, pending.sessionId);
    if (
      queued.length === 0 &&
      pending.awaitingAdoption &&
      pending.attempts < 12 &&
      queueForSession(queuesRef.current, null).length > 0
    ) {
      // The new-thread first turn finished before `send_prompt` returned, so
      // the follow-ups are still under the `new` bucket; wait for adoption.
      pending.attempts += 1;
      scheduleDrainRetry(120);
      return;
    }
    if (queued.length === 0) {
      pendingDrainRef.current = null;
      return;
    }
    const first = queued[0];
    if (first === undefined) {
      pendingDrainRef.current = null;
      return;
    }
    pendingDrainRef.current = null;
    clearDrainTimer();
    void sendQueuedPrompt(pending.sessionId, first, { auto: true });
  }

  /**
   * T70: auto-drain a hidden session's queued follow-up after its turn ended.
   * Uses `send_prompt_to_session` so the displayed session/transcript never
   * changes; the follow-up starts concurrently with any other running turns
   * (the host's 4-turn cap applies). If the finished turn's task has not yet
   * left the registry, retry briefly on the per-session "already running"
   * error; a cap refusal leaves the item queued with an honest toast.
   */
  async function drainHiddenQueue(sessionId: string): Promise<void> {
    if (hiddenDrainInFlightRef.current.has(sessionId)) return;
    const bucket = queueStorageKey(sessionId);
    if (heldQueuesRef.current.has(bucket) || drainingRef.current === bucket) return;
    const item = queueForSession(queuesRef.current, sessionId)[0];
    if (!item) return;
    hiddenDrainInFlightRef.current.add(sessionId);
    try {
      for (let attempt = 0; attempt < 15; attempt += 1) {
        if (heldQueuesRef.current.has(bucket)) return;
        // A worker may have a saved queue from an older version. Keep the
        // local data, but never submit it when the worker finishes.
        const cached = hiddenRunningRef.current.get(sessionId);
        if (
          workerParentId(ref.current.board, sessionId) !== null ||
          (cached && workerParentId(cached.board, sessionId) !== null)
        ) return;
        // A retry belongs only to the original head. Editing, moving or
        // removing it must never submit its replacement behind the user.
        if (queueForSession(queuesRef.current, sessionId)[0] !== item) return;
        if (holdQueuedLocalAction(item.text, sessionId)) return;
        const target = hiddenQueueTarget(item, sessionId, ref.current.board, cached?.board);
        if (!target) {
          heldQueuesRef.current.add(bucket);
          pushToast('warning', 'A background message is paused. Open that chat and review the queue before sending.');
          return;
        }
        try {
          // T91: carry the queued custom-command overrides (agent/model/
          // subtask) through the hidden-session send as well.
          const queuedOverrides = item.overrides ?? null;
          const result = await sendPromptToSession(sessionId, item.text, queuedOverrides, target);
          const latest = queueForSession(queuesRef.current, sessionId).find((entry) => entry.id === item.id);
          if (latest === item) {
            commitQueues(removeQueuedPrompt(queuesRef.current, sessionId, item.id));
          } else if (latest) {
            heldQueuesRef.current.add(bucket);
            pushToast('warning', 'The original message was sent. The edited version is paused in the queue.');
          }
          const nextHistory = recordPrompt(promptHistoryRef.current, item.text);
          promptHistoryRef.current = nextHistory;
          savePromptHistory(nextHistory);
          lastResyncAtRef.current = Date.now();
          update((s) => ({
            ...s,
            // A subtask command runs in a child session; the hidden parent is
            // not busy, so it must not be marked as a running main turn.
            board:
              queuedOverrides?.subtask === true
                ? s.board
                : markSessionRunning(s.board, result.session_id),
          }));
          return;
        } catch (reason) {
          const message = describeError(reason);
          if (
            message.includes('a turn is already running in this session') ||
            message.includes('a turn is already starting')
          ) {
            await new Promise((resolve) => window.setTimeout(resolve, 70));
            continue;
          }
          if (message.includes('Too many turns are running')) {
            pushToast(
              'info',
              `Queued follow-up for “${sessionTitleForId(sessionId)}” is waiting: ${message}`,
            );
            return;
          }
          heldQueuesRef.current.add(bucket);
          pushToast(
            'error',
            `Couldn’t send the queued follow-up: ${message} It’s still queued.`,
          );
          return;
        }
      }
    } finally {
      hiddenDrainInFlightRef.current.delete(sessionId);
    }
  }

  // A prior installation may have stored text without an exact destination.
  // Never infer one on load, on edit or on turn completion. A deliberate
  // Send next may review a single item for the currently displayed chat.
  function offerQueueTransfer(item: QueuedPrompt, target: QueueTarget) {
    const owner = ref.current.composerOwner;
    const tab = ref.current.preferences.activeTabId;
    const original = new WeakRef(item);
    const id = target.kind === 'chat' ? target.sessionId : null;
    for (const toast of ref.current.toasts) {
      if (toast.action?.queueReview) dismissToast(toast.id);
    }
    const reason = item.target ? 'The original chat or project changed.' : 'This queued message has no verified destination.';
    const question = id ? 'Send it to the current chat?' : 'Start a new chat with it in this project?';
    const notice = pushToast('warning', reason + ' ' + question, {
      duration: 15_000,
      action: {
        queueReview: true,
        label: 'Send here',
        ariaLabel: id ? 'Send the reviewed queued message to the current chat'
          : 'Send the reviewed queued message in a new chat in this project',
        onClick: () => {
          const now = ref.current;
          dismissToast(notice);
          const head = queueForSession(queuesRef.current, id)[0];
          if (!now.toasts.some((toast) => toast.id === notice) || !workbenchInputAvailable(now) ||
              now.shellMode || owner !== now.composerOwner ||
              tab !== now.preferences.activeTabId || !head || head !== original.deref() ||
              !sameQueueTarget(target, displayedQueueTarget(now.board))) {
            pushToast('warning', 'The chat or queue changed. Review the message again.');
            return;
          }
          void sendQueuedPrompt(id, head, { auto: false, focus: true, reviewed: target });
        },
      },
    });
  }

  /**
   * Send one queued prompt to the active session. The item is removed
   * optimistically and restored at the head if `send_prompt` rejects (kept in
   * the queue + error toast so the user can retry or remove it). History is
   * recorded only after a successful send; session adoption migrates the
   * remaining `new`-bucket follow-ups onto the created session.
   */
  async function sendQueuedPrompt(
    targetSessionId: string | null,
    item: QueuedPrompt,
    options: { auto: boolean; focus?: boolean; reviewed?: QueueTarget },
  ): Promise<void> {
    if (drainingRef.current || (targetSessionId && hiddenDrainInFlightRef.current.has(targetSessionId))) return;
    const cur = ref.current;
    if (cur.selection || cur.switchingEffort || workerParentId(cur.board) !== null) return;
    if (
      cur.phase !== 'ready' ||
      cur.resyncing ||
      cur.pendingSessionId !== null ||
      cur.board.busy ||
      cur.board.cancelling
    ) {
      return;
    }
    if (currentPermission(cur.board.permissions) !== null) return;
    const expectedKey = queueStorageKey(targetSessionId);
    // Never send a queued prompt into another session: the active bucket must
    // still be the one this prompt belongs to.
    if (queueStorageKey(cur.board.activeSessionId) !== expectedKey) return;
    const queued = queueForSession(queuesRef.current, targetSessionId);
    const current = queued.find((entry) => entry.id === item.id);
    if (current === undefined) return;
    if (holdQueuedLocalAction(current.text, targetSessionId)) return;
    const target = displayedQueueTarget(cur.board);
    if (!target || !sameQueueTarget(options.reviewed ?? current.target, target)) {
      heldQueuesRef.current.add(expectedKey);
      if (!target) pushToast('warning', 'Reopen the chat to review this queued message.');
      else if (options.auto) pushToast('warning', 'A queued message is paused. Review it and choose Send next.');
      else offerQueueTransfer(current, target);
      return;
    }
    clearFast();
    drainingRef.current = expectedKey;
    try {
      commitQueues(removeQueuedPrompt(queuesRef.current, targetSessionId, current.id));
      if (
        pendingDrainRef.current !== null &&
        queueStorageKey(pendingDrainRef.current.sessionId) === expectedKey
      ) {
        pendingDrainRef.current = null;
      }
      clearDrainTimer();
      const before = ref.current;
      // A late rejection must never roll back a different chat's turn,
      // clear its pending drain or resurrect a superseded new-thread queue.
      const handleHiddenFailure = (turnId: string | null) => {
        const now = ref.current;
        if (now.composerOwner === before.composerOwner) return false;
        if (!targetSessionId && now.board.workspacePath !== before.board.workspacePath) {
          const workspace = before.board.workspacePath;
          const pending = draftAt(draftBookRef.current, workspace);
          const queue = restoreQueuedPrompt({ new: pending?.queue ?? [] }, null, current).new;
          rememberDraft({ queue, held: true }, workspace);
          pushToast('error', 'A queued message failed. It is paused in its original project.');
          return true;
        }
        if (!targetSessionId || now.pendingDelete?.hiddenIds.includes(targetSessionId) ||
            workerParentId(now.board, targetSessionId) !== null) {
          pushToast('error', 'A message in a previous draft could not be sent.');
          return true;
        }
        const cached = hiddenRunningRef.current.get(targetSessionId);
        if (cached?.workspacePath === before.board.workspacePath &&
            turnId && cached.board.streamingTurnId === turnId) {
          hiddenRunningRef.current.delete(targetSessionId);
        }
        heldQueuesRef.current.add(expectedKey);
        commitQueues(restoreQueuedPrompt(queuesRef.current, targetSessionId, current));
        pushToast('error', 'A queued message failed. It is paused in its original chat.');
        return true;
      };
      // T70: starting a queued turn supersedes the older hidden cache for THAT
      // displayed session only; other background sessions keep their caches.
      if (before.board.activeSessionId !== null) {
        hiddenRunningRef.current.delete(before.board.activeSessionId);
      }
      // T91: a queued subtask command drains as a real child task, not a main
      // optimistic turn. The parent stays idle; the result appears as a
      // `subtask` tool entry when the child finishes (resync on its
      // `turn_finished`). A failure restores the item at the head of the queue.
      const queuedOverrides = current.overrides ?? null;
      if (queuedOverrides?.subtask === true) {
        update((s) => ({
          ...s,
          historyCursor: null,
          historyDraft: '',
          ...followAfterSubmit(s, current.inPlace),
          ...(options.focus ? { focusSignal: s.focusSignal + 1 } : null),
        }));
        try {
          const result = await sendDisplayed(before.board, current.text, undefined, queuedOverrides, null, target);
          const nextHistory = recordPrompt(promptHistoryRef.current, current.text);
          promptHistoryRef.current = nextHistory;
          savePromptHistory(nextHistory);
          lastResyncAtRef.current = Date.now();
          if (!result.stopped) afterSessionAdopted(result.session_id, result.migrated);
          pushToast(
            'info',
            'Subtask started — its result will appear in this chat when it finishes.',
          );
          void resync();
        } catch (reason) {
          if (handleHiddenFailure(null)) return;
          const message = describeError(reason);
          commitQueues(restoreQueuedPrompt(queuesRef.current, targetSessionId, current));
          pendingDrainRef.current = null;
          clearDrainTimer();
          pushToast(
            'error',
            `Couldn’t send the queued subtask: ${message} It’s still queued.`,
          );
          void resync();
        }
        return;
      }
      const optimistic = beginOptimisticTurn(before.board, current.text, Date.now());
      const turnId = optimistic.turns[optimistic.turns.length - 1]?.id ?? null;
      update((s) => ({
        ...s,
        board: optimistic,
        historyCursor: null,
        historyDraft: '',
        ...followAfterSubmit(s, current.inPlace, optimistic),
        ...(options.focus ? { focusSignal: s.focusSignal + 1 } : null),
      }));
      try {
        const result = await sendDisplayed(before.board, current.text, undefined, queuedOverrides, null, target);
        // Prompt history records prompts when they are actually sent, never
        // when they are merely queued.
        const nextHistory = recordPrompt(promptHistoryRef.current, current.text);
        promptHistoryRef.current = nextHistory;
        savePromptHistory(nextHistory);
        lastResyncAtRef.current = Date.now();
        // A held queue is resumed by an explicit queued send; a rare
        // first-turn-finished race settles once the session is adopted.
        if (!result.stopped) afterSessionAdopted(result.session_id, result.migrated);
      } catch (reason) {
        if (handleHiddenFailure(turnId)) return;
        const message = describeError(reason);
        let next = ref.current.board;
        if (turnId !== null && next.streamingTurnId === turnId) next = rollbackOptimisticTurn(next, turnId);
        next = commandFailed(next, message);
        update((s) => ({ ...s, board: next }));
        // Keep the failed prompt at the head of its queue; auto-drain stops so
        // it never spins, and the user can retry (`Send next`) or remove it.
        commitQueues(restoreQueuedPrompt(queuesRef.current, targetSessionId, current));
        pendingDrainRef.current = null;
        clearDrainTimer();
        pushToast(
          'error',
          options.auto
            ? `Couldn’t send the queued follow-up: ${message} It’s still queued.`
            : `Couldn’t send the queued follow-up: ${message}`,
        );
        void resync();
      }
    } finally {
      drainingRef.current = null;
    }
  }

  /**
   * Post-adoption bookkeeping shared by direct and queued sends: the new
   * session's queue is no longer held after a successful send, and a queued
   * follow-up that was waiting on a first turn that already finished (rare
   * new-thread race) is settled once the session is adopted.
   */
  function afterSessionAdopted(sessionId: string, migrated: number): void {
    if (migrated > 0 && heldQueuesRef.current.has(queueStorageKey(sessionId))) return;
    heldQueuesRef.current.delete(queueStorageKey(sessionId));
    const cur = ref.current;
    if (pendingDrainRef.current !== null || (migrated > 0 && !cur.board.busy)) {
      if (migrated > 0 && !cur.board.busy && pendingDrainRef.current === null) {
        pendingDrainRef.current = {
          sessionId,
          reason: 'completed',
          attempts: 0,
          awaitingAdoption: false,
        };
      }
      scheduleDrainRetry(0);
    }
  }

  function validSubmission(start: AppState) {
    const now = ref.current;
    return sameSubmission(start, now) && now.view === 'workbench' && !now.shellMode &&
      !navigationLocked(now) && workerParentId(now.board) === null &&
      !now.secretRequests.pending.length && !now.questions.pending.length;
  }

  /**
   * Queue the composer draft as a follow-up (busy Enter, Alt+Enter, or the
   * Queue button). The draft is cleared only after a successful enqueue and
   * saved in the active session's queue. Alt+Enter is queue-first even while
   * idle: the queue then drains immediately from the head.
   */
  async function handleQueueDraft(intent?: QueueIntent, prepared?: Awaited<ReturnType<typeof expandCommandDraft>>) {
    flushPendingDeltas();
    const cur = ref.current;
    if (editingQuoteComment(cur.quotes) || cur.attachmentRead || cur.selection || cur.switchingEffort) return;
    if (workerParentId(cur.board) !== null || cur.fast?.status === 'confirming' || consumeDesktopAction(cur)) return;
    clearFast();
    if (consumeDirectoryCommand(cur)) return;
    if (consumeSetupCommand(cur)) return;
    const first = intent === 'first';
    if (first && (!cur.board.busy || cur.board.cancelling)) return;
    // T34: the queue is text-only. Never enqueue (or silently drop) a prompt
    // while attachments are staged; the composer blocks Enter/Alt+Enter/Queue with
    // the same short toast, and this is the App-side guard for any caller.
    if (cur.pendingAttachments.length > 0) {
      const errors = cur.pendingAttachments.every(isPendingImage) ? IMAGE_ERRORS : ATTACHMENT_ERRORS;
      pushToast('error', cur.board.busy || cur.board.cancelling ? errors.busy : errors.notQueueable);
      return;
    }
    if (
      cur.phase !== 'ready' ||
      cur.resyncing ||
      cur.pendingSessionId !== null ||
      !hasQueueablePrompt(cur.draft)
    ) {
      return;
    }
    const sessionId = cur.board.activeSessionId;
    const noSpace = () => {
      if (sessionId && queueSteersRef.current.has(sessionId)) {
        pushToast('info', 'Finish steering the queued message first. Your draft is unchanged.');
        return true;
      }
      const outstanding = drainingRef.current === queueStorageKey(sessionId) ? 1 : 0;
      if (queueForSession(queuesRef.current, sessionId).length + outstanding < MAX_QUEUE_ITEMS) return false;
      pushToast('info', `Queue is full (${MAX_QUEUE_ITEMS}). Send or remove a queued prompt first.`);
      return true;
    };
    if (noSpace()) return;
    // T57: queue the expanded MCP prompt text (arguments validated first); on
    // error the raw command draft, quotes and queue stay untouched.
    const expanded = prepared === undefined ? await expandCommandDraft(cur.draft) : prepared;
    if (!validSubmission(cur)) return;
    if (expanded !== null && 'busy' in expanded) return;
    if (expanded !== null && 'error' in expanded) {
      pushToast('error', expanded.error);
      return;
    }
    // Priority applies only to the run against which it was requested. An
    // MCP prompt may finish after Stop, a replacement turn or a full queue.
    const now = ref.current.board;
    if (first && (!now.busy || now.cancelling || now.streamingTurnId !== cur.board.streamingTurnId)) {
      pushToast('info', 'The running turn changed. Nothing was queued.');
      return;
    }
    if (noSpace()) return;
    // T46: queue the composed prompt (quoted context + user text) so the
    // queued item and the eventual `send_prompt` carry the quotes exactly
    // once. Cards are cleared only after a successful enqueue; a rejected
    // enqueue (full / too long) leaves the draft, quotes and queue untouched.
    // T91: a typed custom command keeps its per-invocation overrides with the
    // queued item (agent/model/subtask/title); ordinary prompts pass null.
    const overrides = expanded?.overrides ?? null;
    const target = displayedQueueTarget(cur.board);
    if (!target || !sameQueueTarget(target, displayedQueueTarget(now))) {
      pushToast('warning', 'The chat changed. Reopen it before queuing a message.');
      return;
    }
    const result = enqueuePrompt(queuesRef.current, sessionId, expanded?.text ?? cur.draft, {
      target,
      typed: expanded === null && !cur.quotes.length ? true : undefined,
      quotes: cur.quotes,
      now: Date.now(),
      overrides,
      position: first ? 'first' : 'last',
      inPlace: intent === 'in-place',
    });
    if (!result.ok) {
      if (result.reason === 'full') {
        pushToast(
          'info',
          `Queue is full (${MAX_QUEUE_ITEMS}) — send or remove a queued prompt first.`,
        );
      } else if (result.reason === 'too-long') {
        pushToast('error', 'Prompt is too long to queue.');
      }
      return;
    }
    commitQueues(result.store);
    persistDraftForSession(sessionId, '');
    update((s) => ({
      ...s,
      draft: '',
      quotes: [],
      historyCursor: null,
      historyDraft: '',
      focusSignal: s.focusSignal + 1,
    }));
    if (
      !cur.board.busy &&
      !cur.board.cancelling &&
      currentPermission(cur.board.permissions) === null
    ) {
      heldQueuesRef.current.delete(queueStorageKey(sessionId));
      pendingDrainRef.current = null;
      clearDrainTimer();
      void sendQueuedPrompt(sessionId, result.item, { auto: false });
    }
  }

  /**
   * T55: steer the running turn with the composer draft (busy Enter under the
   * default Steer preference, or Alt+Enter under Queue). The prompt is composed
   * exactly like a send/queue (T46 quotes included) and is text-only in v1. On
   * success the draft clears and an optimistic `Steered` card is appended — it
   * is deliberately NOT added to the follow-up queue; `steer_injected` later
   * confirms the card and moves the streaming target to it.
   *
   * Legacy hosts only: when `steer_prompt` cannot be admitted because the turn
   * ended/stopped, has no step budget left or the pending-steer cap is full
   * (`classifySteerFailure === 'defer'`), the prompt goes through the normal
   * follow-up queue instead so no text is lost (auto-drain picks it up; an
   * already-idle workspace sends it immediately). Other rejections keep the
   * draft exactly as typed and show the error.
   */
  async function handleSteerDraft(intent?: 'in-place') {
    flushPendingDeltas();
    const cur = ref.current;
    if (editingQuoteComment(cur.quotes) || cur.attachmentRead) return;
    if (workerParentId(cur.board) !== null || cur.fast?.status === 'confirming') return;
    const target = activeSteer(cur.board);
    if (target && queueSteersRef.current.has(target.turn.session_id)) {
      pushToast('info', 'Finish steering the queued message first. Your draft is unchanged.');
      return;
    }
    if (target && (!workbenchInputAvailable(cur) || steeringInFlight.current.has(target.turn.turn_id))) return;
    if (!target) return submitSteerDraft(cur, null, intent);
    // Reserve before expanding a command, touching a draft or making a host
    // request. A failed or cancelled expansion must release its own slot.
    if (!directSteers.reserve(target)) {
      pushToast('warning', 'Review earlier steers or wait for delivery before steering again. Your draft is unchanged.');
      return;
    }
    steeringInFlight.current.add(target.turn.turn_id);
    try {
      await submitSteerDraft(cur, target, intent);
    } finally {
      directSteers.release(target);
      steeringInFlight.current.delete(target.turn.turn_id);
    }
  }

  async function submitSteerDraft(cur: AppState, target: ActiveSteer | null, intent?: 'in-place') {
    if (consumeDesktopAction(cur)) return;
    clearFast();
    if (consumeDirectoryCommand(cur)) return;
    if (consumeSetupCommand(cur)) return;
    if (cur.phase !== 'ready' || cur.resyncing || cur.pendingSessionId !== null) return;
    if (cur.pendingAttachments.length > 0) {
      const errors = cur.pendingAttachments.every(isPendingImage) ? IMAGE_ERRORS : ATTACHMENT_ERRORS;
      pushToast('error', errors.steer);
      return;
    }
    if (!hasSendablePrompt(cur.draft, 0)) return;
    if (cur.board.steering !== undefined && !target) {
      pushToast('warning', 'This turn cannot accept a steer. Your draft is unchanged.');
      return;
    }
    // T57: steer carries the expanded MCP prompt text. On a validation
    // or transport error the original command remains in the editor.
    const expanded = await expandCommandDraft(cur.draft);
    if (!validSubmission(cur)) return;
    if (cur.preferences.activeTabId !== ref.current.preferences.activeTabId ||
        (target ? target !== activeSteer(ref.current.board) || !workbenchInputAvailable(ref.current) ||
          queueSteersRef.current.has(target.turn.session_id)
          : ref.current.board.steering !== undefined)) return;
    if (expanded !== null && 'busy' in expanded) return;
    if (expanded !== null && 'error' in expanded) {
      pushToast('error', expanded.error);
      return;
    }
    // T91: a steered turn cannot change its agent/model mid-flight, and a
    // subtask command must run as its own child task. Commands carrying any
    // execution override are queued as a follow-up instead (the queue stores
    // the overrides and drains them with the normal send path once idle), so
    // the same agent/model/subtask rules apply without losing text.
    const steerOverrides = expanded?.overrides ?? null;
    if (hasCommandOverrides(steerOverrides)) {
      pushToast(
        'info',
        'This command sets an agent/model or runs as a subtask — queued for the next turn.',
      );
      await handleQueueDraft(intent, expanded);
      return;
    }
    const composed = composePromptWithQuotes(expanded?.text ?? cur.draft, cur.quotes);
    const submitted = target ? steerText(composed) : composed;
    if (!submitted) {
      pushToast('warning', 'Enter a valid steer of up to 50,000 characters. Your draft is unchanged.');
      return;
    }
    const tracked = target && directSteers.start(target, submitted, expanded === null ? rejectedDraft(cur) : undefined);
    let result: SteerPromptResult;
    try {
      if (target) {
        if (!tracked) return;
        result = await steerActiveTurn(target.turn, submitted);
        if (!directSteers.pending.has(tracked)) return;
        if (!acceptedSteer(result, target)) {
          rejectDirectSteer(tracked, cur);
          return;
        }
        observeDirectSteer(tracked, tracked.delivery.admitted(result.message_id));
      } else {
        result = await steerPrompt(composed);
      }
    } catch (reason) {
      if (tracked) {
        rejectDirectSteer(tracked, cur);
        return;
      }
      if (target || ref.current.board.steering !== undefined) {
        pushToast('warning', 'Could not steer that turn. Your draft was not sent as a follow-up.');
        return;
      }
      // A deferred steer must never enqueue the new contents of the editor.
      if (!validSubmission(cur)) {
        pushToast('warning', 'The earlier message could not steer the run. Nothing was queued.');
        return;
      }
      const message = describeError(reason);
      if (classifySteerFailure(message) === 'defer') {
        // No text loss: the normal queue path handles the turn-ended race,
        // Stop, a spent step budget and a full pending-steer cap. When the
        // workspace is already idle it drains immediately as a direct send.
        pushToast('info', 'Couldn’t steer — queued as a follow-up.');
        await handleQueueDraft(intent, expanded);
      } else {
        pushToast('error', message);
      }
      return;
    }
    if (!tracked) {
      const nextHistory = recordPrompt(promptHistoryRef.current, composed);
      promptHistoryRef.current = nextHistory;
      savePromptHistory(nextHistory);
    }
    const now = ref.current;
    const clearing = target && activeSteer(now.board) === target && sameSubmission(cur, now) &&
      now.preferences.activeTabId === cur.preferences.activeTabId;
    const saved = !target || (clearing && saveSteerDraft(target, cur.draft, ''));
    if (clearing && !saved) {
      pushToast('warning', 'Steer accepted. The saved draft changed or could not be cleared. Check the chat before resending.');
    }
    update((s) => {
      // A session switch during the await leaves the optimistic card out; the
      // persisted message still shows up in its own session's transcript.
      if (s.composerOwner !== cur.composerOwner || s.board.activeSessionId !== result.session_id ||
          s.preferences.activeTabId !== cur.preferences.activeTabId ||
          (target && activeSteer(s.board) !== target)) {
        return s;
      }
      const board = beginSteerTurn(
        s.board,
        { messageId: result.message_id, text: tracked?.delivery.prompt ?? composed },
        Date.now(),
      );
      const cleared = saved && sameSubmission(cur, s);
      const landing = followAfterSubmit(s, intent === 'in-place', board);
      if (!cleared) return { ...s, board };
      return {
        ...s,
        board,
        draft: '',
        quotes: [],
        historyCursor: null,
        historyDraft: '',
        ...landing,
        focusSignal: s.focusSignal + 1,
      };
    });
    if (!target && ref.current.composerOwner === cur.composerOwner &&
        ref.current.preferences.activeTabId === cur.preferences.activeTabId &&
        ref.current.board.activeSessionId === result.session_id && !ref.current.draft.length) {
      persistDraftForSession(result.session_id, '');
    }
  }

  function saveSteerDraft({ turn }: ActiveSteer, expected: string, next: string) {
    const disk = replaceSavedDraft(turn.session_id, expected, next);
    if (!disk) return false;
    draftsRef.current = projectPending(withoutPending(disk), draftsRef.current.new);
    composerScroll.forget(turn.workspace_path, turn.session_id);
    setDraftsRevision(n => n + 1);
    return true;
  }

  function pauseSteerQueue(id: string) {
    heldQueuesRef.current.add(queueStorageKey(id));
    if (pendingDrainRef.current?.sessionId === id) {
      pendingDrainRef.current = null;
      clearDrainTimer();
    }
  }

  function retainDirectSteer(entry: DirectSteer, status: SteerRecovery['status']) {
    if (!directSteers.pending.has(entry)) return;
    pauseSteerQueue(entry.target.turn.session_id);
    directSteers.retain(entry, status);
    setSteerRecoveries(directSteers.recovery);
    if (!steerChatDisplayed(ref.current.board, entry)) {
      pushToast('warning', 'A steer needs review in another chat. It is kept in this window.');
    }
  }

  function rejectDirectSteer(entry: DirectSteer, start: AppState) {
    if (!directSteers.pending.has(entry)) return;
    if (sameSubmission(start, ref.current)) {
      pauseSteerQueue(entry.target.turn.session_id);
      directSteers.pending.delete(entry);
      pushToast('warning', 'Could not verify delivery. Your draft is unchanged. Check the chat before trying again.');
    } else retainDirectSteer(entry, 'unknown');
  }

  // The admission receipt alone cannot prove the next step ran. Observe
  // broadcasts before any visible-session filtering and use one final
  // persistence check if the turn ended without a matching injection.
  function observeDirectSteer(entry: DirectSteer, action: DeliveryAction) {
    if (action === 'delivered') {
      const late = directSteers.recovery.find(old => old === entry);
      if (!directSteers.pending.delete(entry) && !late) return;
      if (late) {
        directSteers.remove(late);
        setSteerRecoveries(directSteers.recovery);
      }
      promptHistoryRef.current = recordPrompt(loadPromptHistory(), entry.delivery.prompt);
      savePromptHistory(promptHistoryRef.current);
      return;
    }
    if (!directSteers.pending.has(entry) || !entry.delivery.ended) return;
    pauseSteerQueue(entry.target.turn.session_id);
    if (!action) return;
    void queuedSteerDelivered(entry.target.turn, action.check, entry.delivery.prompt).then(
      result => {
        if (!directSteers.pending.has(entry)) return;
        if (result === true) observeDirectSteer(entry, 'delivered');
        else retainDirectSteer(entry, result === false ? 'absent' : 'unknown');
      },
      () => retainDirectSteer(entry, 'unknown'),
    );
  }

  function canRestoreSteer(s: AppState, entry: SteerRecovery) {
    return !!entry.restore && !s.rejected && !s.sendingTurnId && !s.selection && !s.switchingEffort &&
      !s.board.cancelling && !sendInFlightRef.current && canRestoreDraft(s, entry.restore);
  }

  async function resolveDirectSteer(entry: SteerRecovery, action: 'copy' | 'restore' | 'discard') {
    const current = () => {
      const cur = ref.current;
      return directSteers.recovery.includes(entry) && cur.composerOwner === state.composerOwner &&
        cur.preferences.activeTabId === state.preferences.activeTabId && workbenchInputAvailable(cur) &&
        !cur.shellMode && !getContextMenuRequest() && !cur.pendingDelete?.hiddenIds.includes(entry.target.turn.session_id) &&
        steerChatDisplayed(cur.board, entry);
    };
    if (!current()) return;
    if (action === 'copy') {
      const copied = await copyToClipboard(entry.delivery.prompt, current);
      if (current()) pushToast(copied ? 'success' : 'error', copied ? 'Steer copied.' : 'Could not copy the steer.');
      return;
    }
    if (action === 'restore') {
      const draft = entry.restore;
      if (!draft || !canRestoreSteer(ref.current, entry)) return;
      if (!saveSteerDraft(entry.target, '', draft.draft)) {
        pushToast('warning', 'A saved draft changed or could not be written. The steer is still available here.');
        return;
      }
      update(s => restoreDraft(s, draft));
    }
    directSteers.remove(entry);
    setSteerRecoveries(directSteers.recovery);
  }

  // A review pauses only its own queue. A rejected or uncertain steer must
  // never fall through to a new turn, even when the user switches projects.
  function setQueueSteer(id: string, entry?: QueueSteer) {
    const map = new Map(queueSteersRef.current);
    if (entry) map.set(id, entry);
    else map.delete(id);
    queueSteersRef.current = map;
    setQueueSteers(map);
  }

  function queueSteerCurrent(entry: QueueSteer) {
    const cur = ref.current;
    const { target, item, items } = entry;
    const id = target.turn.session_id;
    return cur.composerOwner === entry.owner && cur.preferences.activeTabId === entry.tab &&
      !!cur.board.activeSession && sessionTitle(cur.board.activeSession) === entry.title &&
      activeSteer(cur.board) === target && workbenchInputAvailable(cur) && !cur.shellMode &&
      !getContextMenuRequest() && !cur.sendingTurnId && !cur.attachmentRead &&
      !steeringInFlight.current.has(target.turn.turn_id) &&
      !hiddenDrainInFlightRef.current.has(id) && drainingRef.current !== queueStorageKey(id) &&
      queueForSession(queuesRef.current, id) === items && items.includes(item) &&
      canSteerQueued(item, target.turn);
  }

  function reviewQueueSteer(entry: QueueSteer) {
    const id = entry.target.turn.session_id;
    if (queueSteersRef.current.has(id) || !queueSteerCurrent(entry)) return;
    pauseSteerQueue(id);
    if (!matchesSavedQueues(withoutPending(queuesRef.current))) {
      pushToast('warning', 'The saved queue could not be verified. This queue is paused.');
      return;
    }
    setQueueSteer(id, entry);
  }

  function finishQueueSteer(entry: QueueSteer, result: 'cancel' | 'stale' | 'absent' | 'unknown' | 'delivered') {
    const id = entry.target.turn.session_id;
    if (queueSteersRef.current.get(id) !== entry) return;
    setQueueSteer(id);
    if (result !== 'delivered') {
      if (result !== 'cancel') pushToast('warning', result === 'unknown'
        ? 'Delivery is unconfirmed. Check this chat before resuming the paused queue.'
        : result === 'absent' ? 'The turn did not apply this message. It remains queued and paused.'
        : 'The chat, turn or queue changed. Nothing was sent. The queue is paused.');
      return;
    }
    const store = queuesRef.current;
    const item = entry.item;
    if (!queueForSession(store, id).includes(item) || !canSteerQueued(item, entry.target.turn)) {
      pushToast('warning', 'The message was delivered. Review the changed queue before resuming.');
      return;
    }
    const saved = matchesSavedQueues(withoutPending(store));
    const written = commitQueues(removeQueuedPrompt(store, id, item.id), saved);
    if (!written) {
      pushToast('warning', 'Message delivered. Check the saved queue before resuming because it could not be updated.');
    } else if (!entry.held && !entry.delivery?.ended && activeSteer(ref.current.board) === entry.target) {
      heldQueuesRef.current.delete(queueStorageKey(id));
    }
    promptHistoryRef.current = recordPrompt(promptHistoryRef.current, item.text);
    savePromptHistory(promptHistoryRef.current);
  }

  function observeQueueSteer(entry: QueueSteer, action: DeliveryAction) {
    if (!action || queueSteersRef.current.get(entry.target.turn.session_id) !== entry) return;
    if (action === 'delivered') {
      finishQueueSteer(entry, 'delivered');
      return;
    }
    void queuedSteerDelivered(entry.target.turn, action.check, entry.item.text).then(
      (result) => finishQueueSteer(entry, result === true ? 'delivered' : result === false ? 'absent' : 'unknown'),
      () => finishQueueSteer(entry, 'unknown'),
    );
  }

  async function confirmQueueSteer(entry: QueueSteer) {
    const turn = entry.target.turn;
    if (entry.delivery || queueSteersRef.current.get(turn.session_id) !== entry) return;
    if (!queueSteerCurrent(entry) || !matchesSavedQueues(withoutPending(queuesRef.current))) {
      finishQueueSteer(entry, 'stale');
      return;
    }
    const delivery = new SteerDelivery(entry.item.text);
    const pending = { ...entry, delivery };
    setQueueSteer(turn.session_id, pending);
    steeringInFlight.current.add(turn.turn_id);
    try {
      const receipt = await steerActiveTurn(turn, delivery.prompt);
      if (!acceptedSteer(receipt, entry.target)) finishQueueSteer(pending, 'unknown');
      else observeQueueSteer(pending, delivery.admitted(receipt.message_id));
    } catch {
      finishQueueSteer(pending, 'unknown');
    } finally {
      steeringInFlight.current.delete(turn.turn_id);
    }
  }

  useLayoutEffect(() => {
    if (state.phase === 'ready' && !state.workspaceBusy && !state.resyncing && !state.navigating) {
      for (const entry of directSteers.pending) {
        const { session_id: id, turn_id: turn } = entry.target.turn;
        if (!entry.delivery.ended && (!runningSessionIdsOf(state.board).includes(id) ||
            (state.board.activeSessionId === id && state.board.steering?.kind === 'active' &&
              state.board.steering.turn.turn_id !== turn))) {
          observeDirectSteer(entry, entry.delivery.finished());
        }
      }
    }
    for (const [id, entry] of queueSteersRef.current) {
      if (!entry.delivery) {
        if (!queueSteerCurrent(entry)) finishQueueSteer(entry, 'stale');
      } else if (!queueForSession(queuesRef.current, id).includes(entry.item)) {
        setQueueSteer(id);
      } else if (state.phase === 'ready' && !state.workspaceBusy && !state.resyncing && !state.navigating &&
          (!runningSessionIdsOf(state.board).includes(id) ||
            (state.board.activeSessionId === id && state.board.steering?.kind === 'active' &&
              state.board.steering.turn.turn_id !== entry.target.turn.turn_id))) {
        observeQueueSteer(entry, entry.delivery.finished());
      }
    }
  }, [state, queues, queueSteers, directSteers]);

  /** "Send next" on the strip: resume a held queue (or retry a failed prompt). */
  function handleSendNext() {
    const cur = ref.current;
    if (cur.board.activeSessionId && queueSteersRef.current.has(cur.board.activeSessionId)) return;
    if (workerParentId(cur.board) !== null) return;
    if (
      cur.phase !== 'ready' ||
      cur.board.busy ||
      cur.resyncing ||
      cur.pendingSessionId !== null ||
      cur.board.cancelling ||
      currentPermission(cur.board.permissions) !== null
    ) {
      return;
    }
    const sessionId = cur.board.activeSessionId;
    const first = queueForSession(queuesRef.current, sessionId)[0];
    if (first === undefined) return;
    heldQueuesRef.current.delete(queueStorageKey(sessionId));
    pendingDrainRef.current = null;
    clearDrainTimer();
    void sendQueuedPrompt(sessionId, first, { auto: false, focus: true });
  }

  function handleRemoveQueued(id: string) {
    const sessionId = ref.current.board.activeSessionId;
    const store = removeQueuedPrompt(queuesRef.current, sessionId, id);
    if (store === queuesRef.current) return;
    commitQueues(store);
    if (queueForSession(queuesRef.current, sessionId).length === 0) {
      heldQueuesRef.current.delete(queueStorageKey(sessionId));
      if (
        pendingDrainRef.current !== null &&
        pendingDrainRef.current.sessionId === sessionId
      ) {
        pendingDrainRef.current = null;
        clearDrainTimer();
      }
    }
  }

  function handleMoveQueued(id: string, direction: QueueDirection) {
    const sessionId = ref.current.board.activeSessionId;
    commitQueues(moveQueuedPrompt(queuesRef.current, sessionId, id, direction));
  }

  /** Inline edit save; returns a user-facing error or null on success. */
  function handleEditQueued(id: string, text: string): string | null {
    if (isPrivateCommand(text) || desktopAction(text)) return 'Run this local command directly in the composer.';
    if (directoryArgument(text) !== undefined) return 'Run /cd directly in an idle chat.';
    const sessionId = ref.current.board.activeSessionId;
    const result = updateQueuedPrompt(queuesRef.current, sessionId, id, text);
    if (!result.ok) {
      if (result.reason === 'empty') return 'Prompt cannot be empty.';
      if (result.reason === 'too-long') return 'Prompt is too long to queue.';
      return 'This prompt is no longer queued.';
    }
    commitQueues(result.store);
    return null;
  }

  function handleClearQueued() {
    const sessionId = ref.current.board.activeSessionId;
    const store = clearQueuedPrompts(queuesRef.current, sessionId);
    commitQueues(store);
    heldQueuesRef.current.delete(queueStorageKey(sessionId));
    if (pendingDrainRef.current !== null && pendingDrainRef.current.sessionId === sessionId) {
      pendingDrainRef.current = null;
      clearDrainTimer();
    }
    update((s) => ({ ...s, focusSignal: s.focusSignal + 1 }));
  }

  // --- Composer menu (slash commands + @ workspace files) ------------------
  // Keep raw commands in older queues editable. Never submit one to a
  // model or run its action in a background chat.
  function holdQueuedLocalAction(text: string, sessionId: string | null): boolean {
    if (isPrivateCommand(text) || desktopAction(text)) {
      heldQueuesRef.current.add(queueStorageKey(sessionId));
      pushToast('warning', 'A queued local command was paused. Run it directly in the composer.');
      return true;
    }
    if (directoryArgument(text) === undefined) return false;
    heldQueuesRef.current.add(queueStorageKey(sessionId));
    pushToast('warning', 'A queued /cd was paused. Run it directly in an idle chat.');
    return true;
  }

  // All three submission paths can bypass the popup (paste, Esc, mouse or
  // remapped keys). A workspace template wins the exact token. A missing
  // menu or unsupported local command must never turn into a prompt.
  function consumeDesktopAction(cur: AppState, direct = false): boolean {
    const goal = goalCommand(cur.draft);
    if (goal !== null) {
      if (direct) showGoal(null, goal);
      else pushToast('info', 'Manage goals directly in the composer.');
      return true;
    }
    const question = sideCommand(cur.draft);
    if (question !== null) {
      showSideQuestion(null, question);
      return true;
    }
    const action = desktopAction(cur.draft);
    if (!action) return false;
    if (!cur.composerMenu) {
      void refreshComposerMenu(true);
      pushToast('info', 'Wait for workspace commands to load, then try again.');
      return true;
    }
    if (matchCustomCommandDraft(cur.draft, cur.composerMenu.commands)) return false;
    const command = buildDesktopCommands(cur.composerMenu, true)
      .find((item) => item.builtin && item.name === action.name);
    if (!command || action.error) {
      pushToast('info', action.error ?? 'Select the workspace command from the menu.');
      return true;
    }
    handleComposerCommand(command, action.words);
    return true;
  }

  function closeComposerSecret(editor: ComposerSecret | null) {
    if (!editor || ref.current.secretEditor !== editor) return;
    update((s) => ({ ...s, secretEditor: null, focusSignal: s.focusSignal + 1 }));
  }

  async function saveComposerSecret(editor: ComposerSecret | null, input: EnvSecretInput) {
    if (!editor?.overview || ref.current.secretEditor !== editor ||
        editor.workspace !== ref.current.board.workspacePath) return 'Reopen the editor in this project.';
    try {
      const result = await setEnvSecret({ ...input, workspace_path: editor.workspace });
      if (ref.current.secretEditor === editor) {
        closeComposerSecret(editor);
        if (result.workspace_path === editor.workspace) pushToast('success', 'Secret saved.');
        else pushToast('warning', 'The project changed. Check Secrets in Settings.');
      }
      return null;
    } catch {
      // Transport errors can include untrusted request data. Never display
      // them or interpolate the name or value into logs and notifications.
      return 'Could not save the secret. Check the project and try again.';
    }
  }

  async function openComposerSecret(name: string, workspace: string) {
    const editor: ComposerSecret = { name, workspace, overview: null };
    update((s) => ({ ...s, secretEditor: editor }));
    try {
      const overview = await listEnvSecrets();
      if (ref.current.secretEditor !== editor) return;
      if (overview.workspace_path === workspace) {
        update((s) => ({ ...s, secretEditor: { ...editor, overview } }));
        return;
      }
    } catch {
      // Do not render a raw transport error in a credentials workflow.
    }
    if (ref.current.secretEditor === editor) {
      closeComposerSecret(editor);
      pushToast('warning', 'Could not check this project. Reopen the secret editor to try again.');
    }
  }

  // Enter, queue, steer and the popup all use the same local action. A bare
  // custom alias can still prefill its template. It never receives arguments.
  function consumeSetupCommand(cur: AppState, picked?: SetupAction): boolean {
    const command = setupCommand(picked ? '/' + picked : cur.draft);
    if (!command) return false;
    if (!workbenchInputAvailable(cur) || cur.shellMode || cur.attachmentRead ||
        cur.sendingTurnId || sendInFlightRef.current || mcpPromptBusyRef.current ||
        workerParentId(cur.board) !== null || !cur.board.workspacePath) return true;
    if (!picked && command.bare) {
      const shadow = cur.composerMenu?.commands.find((item) =>
        !item.builtin && !item.mcp && item.template !== null && item.name === command.action);
      if (shadow) {
        handleComposerCommand(shadow);
        return true;
      }
    }
    const session = cur.board.activeSessionId;
    const saved = draftForSession(session);
    const draft = saved === cur.draft || isPrivatePrefix(saved) ? '' : saved;
    persistDraftForSession(session, draft);
    update((s) => ({
      ...s, draft, fast: null, historyDraft: '', historyCursor: null, focusSignal: s.focusSignal + 1,
    }));
    if (command.action === 'secret') {
      void openComposerSecret(command.name, cur.board.workspacePath);
    } else if (cur.board.busy || cur.board.cancelling || runningSessionIdsForTabs(cur.board).size > 0) {
      pushToast('info', 'Finish running turns before connecting a provider.');
    } else if (cur.quotes.length || cur.pendingAttachments.length) {
      pushToast('info', 'Send or remove staged context before connecting a provider.');
    } else {
      openProviderSetup(true);
    }
    return true;
  }

  function consumeDirectoryCommand(cur: AppState): boolean {
    const path = directoryArgument(cur.draft);
    if (path === undefined || matchCustomCommandDraft(cur.draft, cur.composerMenu?.commands ?? [])) {
      return false;
    }
    const sessionId = cur.board.activeSessionId;
    if (!sessionId || !cur.board.activeSession) {
      pushToast('info', 'Start a conversation before changing its directory.');
    } else if (navigationLocked(cur) || cur.board.busy || cur.board.cancelling ||
      drainingRef.current || sendInFlightRef.current) {
      pushToast('info', 'Wait for this chat to become idle before using /cd.');
    } else if (path === '' || (path && /[\r\n]/.test(path))) {
      pushToast('info', 'Use /cd <path> inside this workspace or /cd --reset.');
    } else {
      sendInFlightRef.current = true;
      void changeSessionDirectory(sessionId, cur.board.workspacePath, path).then((directory) => {
        const current = ref.current;
        if (!sameComposerOrigin(cur.board, current.board) || current.pendingSessionId !== null) return;
        if (current.draft === cur.draft) handleDraftChange('');
        pushToast('success', `Chat directory set to ${directory}`);
      }, (reason) => {
        if (sameComposerOrigin(cur.board, ref.current.board)) pushToast('error', describeError(reason));
      }).finally(() => { sendInFlightRef.current = false; });
    }
    return true;
  }

  // The menu is additive: when the host cannot list files (for example while
  // the runtime is unavailable) the composer keeps its local built-in commands.
  const composerMenuAtRef = useRef(0);
  const composerMenuSequence = useRef(0);
  // Both the full menu and the cached prompts query deliver this one field.
  // Keep the most recent successful read even if the older request finishes last.
  const promptReads = useRef({ requested: 0, delivered: 0 });
  const catalogRefresh = useRef<ReturnType<typeof mcpCatalogRefresh> | null>(null);
  useLayoutEffect(() => {
    const owner = state.composerOwner;
    let disposed = false;
    const current = () => !disposed && owner === ref.current.composerOwner &&
      ref.current.phase === 'ready' && !ref.current.setupReconfigure;
    const refresh = mcpCatalogRefresh(async () => {
      if (!current()) return;
      const { board, composerMenu } = ref.current;
      if (!composerMenu) return refreshComposerMenu(true);
      const ticket = ++promptReads.current.requested;
      try {
        const prompts = await listMcpPrompts(board.workspacePath);
        if (!current() || board.workspacePath !== ref.current.board.workspacePath ||
            !ref.current.composerMenu || ticket < promptReads.current.delivered) return;
        promptReads.current.delivered = ticket;
        update((s) => s.composerMenu ? {
          ...s, composerMenu: { ...s.composerMenu, mcp_prompts: prompts },
        } : s);
      } catch {
        // Keep the last menu. The next change or an explicit open retries.
      }
    }, async () => {
      if (current() && (ref.current.view === 'settings' || ref.current.mcpPickerOpen)) {
        await refreshSettingsOverview();
      }
    });
    catalogRefresh.current = refresh;
    return () => {
      disposed = true;
      catalogRefresh.current = null;
      refresh.dispose();
    };
  }, [state.composerOwner]);
  useLayoutEffect(() => () => { composerMenuSequence.current += 1; }, []);
  // T57: one MCP `prompts/get` at a time; a double Enter while the prompt is
  // being fetched must never fall through and send the raw `/server:prompt`
  // text or duplicate the turn.
  const mcpPromptBusyRef = useRef(false);
  async function refreshComposerMenu(force = false): Promise<void> {
    if (ref.current.phase !== 'ready') return;
    const now = Date.now();
    if (!force && now - composerMenuAtRef.current < 1500) return;
    composerMenuAtRef.current = now;
    const sequence = ++composerMenuSequence.current;
    const ticket = ++promptReads.current.requested;
    const owner = ref.current.composerOwner;
    const workspace = ref.current.board.workspacePath;
    try {
      const menu = await getComposerMenu();
      if (sequence !== composerMenuSequence.current || owner !== ref.current.composerOwner) return;
      if (ref.current.phase !== 'ready' || ref.current.board.workspacePath !== workspace) return;
      const keepPrompts = ticket < promptReads.current.delivered;
      if (!keepPrompts) promptReads.current.delivered = ticket;
      update((s) => ({
        ...s, composerMenu: keepPrompts && s.composerMenu
          ? { ...menu, mcp_prompts: s.composerMenu.mcp_prompts } : menu,
      }));
    } catch {
      // Keep the previous menu (or the frontend fallback commands).
    }
  }
  const handleComposerMenuOpen = useCallback(() => {
    void refreshComposerMenu();
    // T44: opening the `@` popup also refreshes the cross-project session list
    // (throttled like the other overview refreshes; the last good list stays
    // visible while it loads).
    void refreshHomeOverview();
  }, []);

  // --- MCP prompt slash commands (T57) -------------------------------------
  // A draft starting with a connected `/server:prompt args…` command is
  // expanded through `invoke_mcp_prompt` (`prompts/get`) at the submit
  // boundary: positional arguments are validated against the cached prompt
  // definition, missing required/extra arguments are rejected with usage, and
  // the rendered prompt text (with its `MCP prompt · server/prompt` marker) is
  // what send/queue/steer then carries. Returns null for every ordinary draft,
  // so all non-MCP paths stay exactly as they were.
  //
  // T79: a leading **custom** slash command (`/name` or `/name args…`, matched
  // against the live composer menu) expands its saved Markdown template at the
  // same send/queue/steer boundary: `$ARGUMENTS` → the typed text, `$1..$N` →
  // positional arguments (appended after a blank line when no placeholder is
  // present). Built-ins, MCP prompts (`server:prompt`) and unknown names still
  // fall through unchanged.
  //
  // T91: the matched command's `agent` / `model` / `subtask` frontmatter is
  // returned as per-invocation overrides. Commands without those fields return
  // `overrides: null`, keeping every pre-T91 payload unchanged. An invalid
  // agent/model is rejected by the host at the send boundary (clean error, no
  // turn, draft restored) — never sent as a half-expanded prompt.
  async function expandCommandDraft(
    rawDraft: string,
  ): Promise<
    | { text: string; overrides: CommandOverrides | null }
    | { error: string }
    | { busy: true }
    | null
  > {
    if (isPrivateCommand(rawDraft)) return { busy: true };
    const customMatch = matchCustomCommandDraft(
      rawDraft,
      ref.current.composerMenu?.commands ?? [],
    );
    if (customMatch !== null) {
      const text = expandCustomCommandTemplate(customMatch.template, customMatch.argsText);
      if (goalCommand(text) !== null) return { error: 'Review goals directly, outside a template.' };
      if (isPrivateCommand(text)) return { error: sideCommand(text) !== null
        ? 'Review side questions directly, outside a template.'
        : 'Use a local setup command directly, outside a template.' };
      if (desktopAction(text)) return { error: 'Run a local command directly, outside a template.' };
      return { text, overrides: commandOverridesForMatch(customMatch) };
    }
    const current = ref.current;
    const match = resolveMcpDraft(current.mcpBinding, rawDraft, current.composerMenu?.mcp_prompts ?? []);
    if (match === null || 'error' in match) return match;
    // A second Enter while the first `prompts/get` is in flight is ignored
    // silently (the first submit owns the draft) — never send raw command text.
    if (mcpPromptBusyRef.current) return { busy: true };
    const validated = buildMcpPromptArguments(match.prompt, match.args);
    if (!validated.ok) {
      return {
        error:
          validated.error ??
          `Invalid arguments for /${match.prompt.command}. Usage: ${validated.usage}`,
      };
    }
    mcpPromptBusyRef.current = true;
    try {
      const result = await invokeMcpPrompt(
        current.board.workspacePath,
        match.prompt,
        validated.arguments,
      );
      return checkedMcpResult(match.prompt, ref.current.composerMenu?.mcp_prompts ?? [], result);
    } catch (reason) {
      return { error: describeError(reason) };
    } finally {
      mcpPromptBusyRef.current = false;
    }
  }

  // --- Recent projects (project switcher) ---------------------------------
  // Best-effort: a failed refresh keeps the previous list, and the menu always
  // synthesizes the current workspace so switching can never be blocked. Stale
  // responses from an older request are dropped by sequence number.
  useEffect(() => {
    const changed = (event: StorageEvent) => {
      if (event.key === null || event.key === PROJECT_NAMES_KEY) {
        update((s) => ({ ...s, projectNames: loadProjectNames() }));
      }
    };
    window.addEventListener('storage', changed);
    return () => window.removeEventListener('storage', changed);
  }, [update]);
  const projectsAtRef = useRef(0);
  const projectRequestSeqRef = useRef(0);
  const projectRead = useRef(0);
  const projectListing = useRef<ProjectListing | null>(null);
  function acceptProjects(candidate: ProjectListing) {
    const current = latestProjectListing(projectListing.current, candidate);
    projectListing.current = current;
    return current;
  }
  async function refreshProjects(force = false): Promise<void> {
    if (ref.current.phase !== 'ready') return;
    const now = Date.now();
    if (!force && now - projectsAtRef.current < 1500) return;
    projectsAtRef.current = now;
    const seq = (projectRequestSeqRef.current += 1);
    const workspace = ref.current.board.workspacePath;
    const request = ++projectRead.current;
    try {
      const projects = await listProjects();
      const cur = ref.current;
      if (seq !== projectRequestSeqRef.current || cur.phase !== 'ready' || cur.board.workspacePath !== workspace) return;
      const listing = acceptProjects({ workspace, request, projects });
      update((s) => {
        if (s.projects === listing.projects) return s;
        const overview = s.overview && listedOverview(s.overview, listing);
        return {
          ...s, projects: listing.projects, overview,
          closedLookup: overview && overview !== s.overview ? retainClosedLookup(s, overview) : s.closedLookup,
        };
      });
    } catch {
      // Keep the previous list; the menu still shows the current project and
      // `Open folder…`, so a failed refresh never blocks switching.
    }
  }

  // --- Git worktrees (T37) --------------------------------------------------
  // Best-effort like the project list: stale responses are dropped and the
  // last good inventory stays visible while refreshing. A non-git workspace
  // resolves with `Not a git repository.` and is rendered as a quiet empty
  // state (not a generic error). `reset` clears stale action/confirm state
  // when the workspace or Settings tab changes.
  // T48: each load also reads the project-level startup script settings from
  // the base repo's `opencode.toml` (`get_worktree_settings`), in parallel with
  // the inventory so the startup card is ready with the list.
  const worktreeTriggerRef = useRef<HTMLButtonElement>(null);
  // Worktree reuse is opt-in and scoped to the exact main checkout. Keep
  // choices outside general preferences so unrelated writes cannot roll back
  // an explicit selection in another window.
  const [checkoutDefaults, setCheckoutDefaults] = useState(() => checkoutChoices());
  const [checkoutSaving, setCheckoutSaving] = useState(false);
  const checkoutWrite = useRef(0);
  const checkoutReading = useRef(0);
  // A browser frame may run before React commits the new project. Read the
  // button after the requested commit, keeping cancellation armed throughout.
  const [checkoutCommit, setCheckoutCommit] = useState(0);
  const checkoutAnchor = useRef<{
    request: number;
    finish: (anchor: HTMLButtonElement | null) => void;
  } | null>(null);
  useLayoutEffect(() => {
    const pending = checkoutAnchor.current;
    if (!pending || pending.request !== checkoutCommit) return;
    checkoutAnchor.current = null;
    const live = ref.current;
    const current = state.composerOwner === live.composerOwner &&
      state.board.workspacePath === live.board.workspacePath && !state.workspaceBusy;
    pending.finish(current ? worktreeTriggerRef.current : null);
  }, [checkoutCommit, state.composerOwner, state.board.workspacePath, state.workspaceBusy]);
  const checkoutSavingRef = useRef(false);
  useEffect(() => {
    const changed = (event: StorageEvent) => {
      if (event.key === null || event.key === WORKSPACE_DRAFTS_KEY) {
        checkoutReading.current++;
        const cur = ref.current;
        if (cur.checkoutOffer && draftAt(loadWorkspaceDrafts(), cur.board.workspacePath)) {
          update((s) => ({ ...s, checkoutOffer: undefined }));
        }
      }
      if (event.key !== null && event.key !== CHECKOUT_CHOICES_KEY) return;
      checkoutReading.current++;
      checkoutWrite.current++;
      checkoutSavingRef.current = false;
      setCheckoutSaving(false);
      setCheckoutDefaults(checkoutChoices());
    };
    window.addEventListener('storage', changed);
    return () => {
      checkoutReading.current++;
      checkoutWrite.current++;
      checkoutAnchor.current?.finish(null);
      checkoutAnchor.current = null;
      window.removeEventListener('storage', changed);
    };
  }, []);

  // Changing Settings in this window or another can affect the open new
  // chat. Offer the new destination inline. Never change the workspace,
  // open a dialog or take keyboard focus in response to a storage event.
  const previousCheckouts = useRef(checkoutDefaults);
  useLayoutEffect(() => {
    const before = previousCheckouts.current;
    previousCheckouts.current = checkoutDefaults;
    const cur = ref.current;
    const workspace = cur.board.workspacePath;
    const target = checkoutDefaults.find((row) => row.repo_root === workspace);
    if (sameCheckout(before.find((row) => row.repo_root === workspace), target)) return;
    const changed = changedDraftCheckout(cur.worktrees, workspace, before, checkoutDefaults);
    const draft = cur.view === 'settings' ? { ...cur, view: 'workbench' as const } : cur;
    const offer = changed && !cur.worktreesError && untouchedCheckoutDraft(draft) &&
      !draftAt(draftBookRef.current, workspace) && !draftAt(loadWorkspaceDrafts(), workspace)
      ? changed : undefined;
    if (offer || cur.checkoutOffer) update((s) => ({ ...s, checkoutOffer: offer }));
  }, [checkoutDefaults, update]);

  function closeCheckoutOffer(offer: CheckoutChoice, accept: boolean) {
    const cur = ref.current;
    if (cur.checkoutOffer !== offer || cur.composerOwner !== state.composerOwner) return;
    update((s) => ({ ...s, checkoutOffer: undefined }));
    const workspace = cur.board.workspacePath;
    if (!accept || workspace !== offer.repo_root || !untouchedCheckoutDraft(cur) ||
        cur.worktreesError || checkoutRoot(cur.worktrees, workspace) !== workspace ||
        !sameCheckout(offer, checkoutChoices().find((row) => row.repo_root === workspace))) return;
    void startWithCheckout(cur, [offer], 'preference');
  }

  function checkoutIntent(cur: AppState) {
    const root = checkoutRoot(cur.worktrees, cur.board.workspacePath);
    if (!root) return;
    const expected = checkoutChoices().find((row) => row.repo_root === root);
    if (expected && !('create' in expected)) return { root, expected, generation: checkoutWrite.current };
  }

  async function rememberCheckout(
    intent: { root: string; expected?: CheckoutChoice; generation: number } | undefined,
    path: string, action?: 'enable' | 'remember' | 'new',
  ) {
    const start = ref.current;
    if (!intent || intent.generation !== checkoutWrite.current || start.board.workspacePath !== path) return;
    const { root, expected } = intent;
    const generation = ++checkoutWrite.current;
    checkoutReading.current++;
    checkoutSavingRef.current = true;
    setCheckoutSaving(true);
    const valid = () => {
      const cur = ref.current;
      return generation === checkoutWrite.current && start.composerOwner === cur.composerOwner &&
        cur.board.workspacePath === path && ((action !== 'enable' && action !== 'new') || (cur.view === 'settings' &&
          cur.settingsTab === 'worktrees' && cur.worktrees === start.worktrees));
    };
    try {
      const captured = await draftCheckout(path);
      if (!valid()) return;
      const saved = validCheckout(captured, root, path) && saveCheckoutChoice(root, expected,
        action === 'new' ? { create: true, repo_root: root, project_id: captured.project_id } : captured);
      if (saved) {
        setCheckoutDefaults(saved);
        if (action === 'remember') pushToast('success', 'New chats will use this checkout.');
      } else {
        setCheckoutDefaults(checkoutChoices());
        pushToast('warning', 'Could not save the checkout choice. Review Worktrees in Settings.');
      }
    } catch {
      if (valid()) pushToast('warning', 'Could not verify this checkout. Your previous setting is unchanged.');
    } finally {
      if (generation === checkoutWrite.current) {
        checkoutSavingRef.current = false;
        setCheckoutSaving(false);
      }
    }
  }

  function setCheckoutDefault(mode: CheckoutMode) {
    const cur = ref.current;
    const root = checkoutRoot(cur.worktrees, cur.board.workspacePath);
    if (!root || cur.view !== 'settings' || cur.settingsTab !== 'worktrees' ||
        cur.worktrees !== state.worktrees || cur.worktreesLoading || cur.worktreesError ||
        worktreeSwitchBlocked() || checkoutSavingRef.current) return;
    const expected = checkoutDefaults.find((row) => row.repo_root === root);
    if (mode === checkoutMode(expected)) return;
    if (mode !== 'current') {
      void rememberCheckout({ root, expected, generation: checkoutWrite.current },
        cur.board.workspacePath, mode === 'new' ? 'new' : 'enable');
      return;
    }
    checkoutReading.current++;
    checkoutWrite.current++;
    const saved = saveCheckoutChoice(root, expected, undefined);
    setCheckoutDefaults(saved ?? checkoutChoices());
    if (!saved) pushToast('warning', 'Could not update the checkout setting. Try again.');
  }

  function untouchedCheckoutDraft(cur: AppState) {
    const { board } = cur;
    return !board.activeSessionId && !board.activeSession && !board.turns.length && !board.busy &&
      !board.cancelling && !runningSessionIdsOf(board).length && !cur.draft && !cur.quotes.length &&
      !cur.pendingAttachments.length && !cur.attachmentRead && !cur.pendingDelete && !cur.workspaceAccess &&
      !cur.selection && !cur.switchingEffort && !cur.draftEffort && !cur.workspaceDock.expanded &&
      !cur.worktreeSettingsSaving && !cur.terminalOpen && !cur.sendingTurnId && !cur.shellMode &&
      !checkoutSavingRef.current && !firstSendRef.current && !sendInFlightRef.current &&
      !mcpPromptBusyRef.current && !selectionTransition(cur) && workbenchInputAvailable(cur);
  }

  // A newly opened project may already have an opt-in for a fresh
  // worktree. Offer the form only for a blank composer. Explicit folder
  // opens must never switch the user to a remembered checkout.
  function offerProjectWorktree() {
    const choices = checkoutChoices().filter((row) => 'create' in row);
    if (choices.length && untouchedCheckoutDraft(ref.current)) {
      void startWithCheckout(ref.current, choices, 'project');
    }
  }

  async function startWithCheckout(
    cur: AppState, choices: CheckoutChoice[], reason: 'new' | 'project' | 'preference' = 'new',
  ) {
    const request = ++checkoutReading.current;
    const cancel = (event: Event) => {
      if (event.type !== 'blur' || event.target === window) checkoutReading.current++;
    };
    const interrupts = ['keydown', 'pointerdown', 'beforeinput', 'blur'] as const;
    for (const event of interrupts) window.addEventListener(event, cancel, true);
    try {
      if (reason === 'new') await enterNewThread();
      const origin = ref.current;
      const workspace = cur.board.workspacePath;
      const ready = () => {
        const latest = ref.current;
        return request === checkoutReading.current && latest.board.workspacePath === workspace &&
          latest.composerOwner === origin.composerOwner && latest.composerRevision === origin.composerRevision &&
          !draftAt(draftBookRef.current, workspace) && untouchedCheckoutDraft(latest);
      };
      if (!ready()) return;
      const list = await listWorktrees();
      if (!ready()) return;
      const root = checkoutRoot(list, workspace);
      const target = choices.find((row) => row.repo_root === root);
      if (!root || !target) return;
      if ('create' in target) {
        const source = await draftCheckout(workspace);
        if (!ready() || !validCheckout(source, root, workspace) || source.project_id !== target.project_id) return;
        // A project switch or a new ephemeral chat can replace the composer
        // anchor. Never let a delayed response open over an edited draft.
        const anchor = await new Promise<HTMLButtonElement | null>((finish) => {
          checkoutAnchor.current?.finish(null);
          checkoutAnchor.current = { request, finish };
          setCheckoutCommit(request);
        });
        const latest = ref.current;
        if (!ready() || !anchor?.isConnected || anchor.disabled || latest.worktreeMenuAnchor ||
            latest.projectMenuAnchor || latest.paletteOpen || latest.worktreeBusy ||
            draftAt(loadWorkspaceDrafts(), workspace) ||
            !sameCheckout(target, checkoutChoices().find((row) => row.repo_root === root))) return;
        openWorktreeMenu(anchor, 'create');
        return;
      }
      if (reason === 'project' || target.path === workspace || !list.worktrees.some((row) =>
          row.path === target.path && !row.prunable && !row.is_current)) return;
      const source = await draftCheckout(workspace);
      if (!ready() || !recallCheckout(list, workspace, source, target) ||
          !sameCheckout(target, checkoutChoices().find((row) => row.repo_root === root))) return;
      const disk = loadWorkspaceDrafts();
      if (draftAt(disk, workspace) || draftAt(disk, target.path) ||
          draftAt(draftBookRef.current, target.path)) return;
      await submitWorkspace(target.path, 'New chat in ' + workspaceBasename(target.path) + '.', false,
        { recall: { source, target } });
    } catch {
      // A cold, missing or unavailable checkout leaves the focused draft alone.
    } finally {
      for (const event of interrupts) window.removeEventListener(event, cancel, true);
    }
  }


  const worktreesSeqRef = useRef(0);
  async function refreshWorktrees(reset = false): Promise<void> {
    if (ref.current.phase !== 'ready') return;
    const workspace = ref.current.board.workspacePath;
    const seq = (worktreesSeqRef.current += 1);
    update((s) =>
      s.phase === 'ready'
        ? {
            ...s,
            worktreesLoading: true,
            worktreeActionError: null,
            worktreeConfirmPath: null,
            ...(reset
              ? {
                  worktrees: null,
                  worktreesError: null,
                  worktreeCreateError: null,
                  worktreeSettings: null,
                  worktreeSettingsError: null,
                  worktreeSettingsLoading: true,
                  worktreeSettingsSaveError: null,
                }
              : {}),
          }
        : s,
    );
    const [listResult, settingsResult] = await Promise.allSettled([
      listWorktrees(),
      getWorktreeSettings(),
    ]);
    if (seq !== worktreesSeqRef.current || ref.current.board.workspacePath !== workspace) return;
    if (listResult.status === 'fulfilled') {
      const list = listResult.value;
      const settings = settingsResult.status === 'fulfilled' && settingsResult.value &&
        worktreeSettingsMatch(list, settingsResult.value) ? settingsResult.value : null;
      const settingsError = settingsResult.status === 'rejected' ? describeError(settingsResult.reason) :
        settings ? null : 'The startup settings do not match this repository. Refresh worktrees.';
      update((s) =>
        s.phase === 'ready'
          ? {
              ...s,
              worktrees: list,
              worktreesLoading: false,
              worktreesError: null,
              worktreeSettings: settings,
              worktreeSettingsLoading: false,
              worktreeSettingsError: settingsError,
              ...(settings !== null ? { worktreeSettingsSaveError: null } : {}),
            }
          : s,
      );
    } else {
      update((s) =>
        s.phase === 'ready'
          ? {
              ...s,
              worktrees: null,
              worktreesLoading: false,
              worktreesError: describeError(listResult.reason),
              // Non-git (or a failed list): no startup settings to show; the
              // non-git empty state renders instead of the startup card.
              worktreeSettings: null,
              worktreeSettingsLoading: false,
              worktreeSettingsError: null,
            }
          : s,
      );
    }
  }

  // --- Home overview (Home + global Search) --------------------------------
  // `get_home_overview` returns used projects + recent top-level sessions
  // across every workspace. Best-effort like refreshProjects: stale responses
  // are dropped, errors are kept for the view's inline retry state, and the
  // last good overview stays visible while refreshing.
  const overviewAtRef = useRef(0);
  const overviewSeqRef = useRef(0);
  // Coalesced overview requests may supersede a move refresh. Keep the
  // affected IDs until the next authoritative overview reaches the renderer.
  const movedChats = useRef(new Set<string>());
  /** Element focused before the command palette opened (restored on dismiss). */
  const paletteReturnFocusRef = useRef<HTMLElement | null>(null);
  async function refreshHomeOverview(force = false): Promise<void> {
    if (ref.current.phase !== 'ready') return;
    const now = Date.now();
    if (!force && now - overviewAtRef.current < 1500) return;
    overviewAtRef.current = now;
    const seq = (overviewSeqRef.current += 1);
    const workspace = ref.current.board.workspacePath;
    const read = ++projectRead.current;
    // This refresh also runs at bootstrap, after setup and on focus resync.
    // Keep it independent from overview failures and startup readiness.
    const archives = refreshSessionArchives();
    update((s) => (s.phase === 'ready' ? { ...s, overviewLoading: true } : s));
    try {
      // The legacy empty-session list is independent of the overview. Start
      // both once, in parallel, even if the overview fails or stalls.
      const request = getHomeOverview();
      const visibility = Promise.all([refreshEmptySessions(), archives]);
      void visibility.then(() => {
        if (seq === overviewSeqRef.current) {
          update((s) => s.phase !== 'ready' || s.closedMetadataReady ? s : { ...s, closedMetadataReady: true });
        }
      });
      const response = await request;
      if (seq !== overviewSeqRef.current || ref.current.phase !== 'ready') return;
      if (ref.current.board.workspacePath !== workspace || response.workspace_path !== workspace) {
        throw new Error('The workspace changed. Refresh recent projects to try again.');
      }
      const listing = acceptProjects({ workspace, request: read, projects: response.projects });
      const overview = listedOverview(response, listing);
      const pending = movedChats.current;
      movedChats.current = new Set();
      update((s) => {
        if (s.phase !== 'ready') return s;
        const board = s.board;
        const departed = pending.size && board.workspacePath === overview.workspace_path
          ? movedFamily(board.sessions, overview.sessions, board.workspacePath, pending,
              new Set([...runningSessionIdsOf(board), board.activeSessionId ?? '', s.pendingSessionId ?? '']))
          : null;
        return {
          ...s, projects: listing.projects, overview, overviewLoading: false, overviewError: null,
          closedLookup: retainClosedLookup(s, overview),
          board: departed?.size
            ? { ...board, sessions: board.sessions.filter((row) => !departed.has(row.id)) }
            : board,
        };
      });
      // A missing foreign chat may be older than Home's 200 rows. Wait
      // for visibility overlays, without delaying Home or the workbench.
      if (ref.current.closedTabs.some((tab) => tab.restored)) {
        void visibility.then(() => refreshClosedOwners(overview, seq));
      }
    } catch (reason) {
      if (seq !== overviewSeqRef.current) return;
      update((s) =>
        s.phase === 'ready'
          ? { ...s, overviewLoading: false, overviewError: describeError(reason) }
          : s,
      );
    }
  }

  async function refreshClosedOwners(overview: HomeOverview, seq: number) {
    const origin = ref.current;
    const current = (s: AppState) => seq === overviewSeqRef.current && s.overview === overview &&
      s.composerOwner === origin.composerOwner && s.phase === 'ready' && !s.setupReconfigure &&
      !s.workspaceBusy && !s.resyncing && s.pendingSessionId === null;
    if (!current(origin)) return;
    const request = missingClosedTabs(origin);
    if (!request) return;
    try {
      const rows = await closedChatOwners(request.sessionIds);
      update((s) => {
        if (!current(s)) return s;
        const closedLookup = resolveClosedLookup(s, request, rows);
        return closedLookup?.owners.size ? { ...s, closedLookup } : s;
      });
    } catch {
      // A transient error or an older native host leaves only verified
      // Home and active-workspace rows. The next refresh can retry.
    }
  }

  /**
   * T71: refresh the ids of abandoned empty sessions (top-level, childless,
   * untitled, zero messages) reported by the host. Stale responses are dropped;
   * a failure keeps the previous set so the rail never flickers.
   */
  async function refreshEmptySessions(): Promise<void> {
    if (ref.current.phase !== 'ready') return;
    const seq = (emptySessionsSeqRef.current += 1);
    try {
      const ids = await listEmptySessions();
      if (seq !== emptySessionsSeqRef.current) return;
      update((s) => (s.phase === 'ready' ? { ...s, emptySessionIds: ids } : s));
    } catch {
      // Best effort: legacy empty rows stay visible only if the host cannot
      // answer; hiding/pruning never blocks the rail or session switching.
    }
  }

  // --- Settings overview + permission changes (T6.3) -----------------------
  // `get_settings_overview` returns the global config path, effective global
  // permissions and the read-only global MCP list. Best-effort like the other
  // refreshes: stale responses are dropped, the last good overview stays while
  // refreshing and errors show an inline Retry in the Permissions/MCP panels.
  const settingsSeqRef = useRef(0);
  async function refreshSettingsOverview(): Promise<void> {
    if (ref.current.phase !== 'ready') return;
    const seq = (settingsSeqRef.current += 1);
    const workspace = ref.current.board.workspacePath;
    update((s) => (s.phase === 'ready' ? { ...s, settingsLoading: true } : s));
    try {
      const overview = await getSettingsOverview();
      if (seq !== settingsSeqRef.current || ref.current.board.workspacePath !== workspace) {
        // Discard all setting values. The host capability still rules out
        // future use of a command that cannot verify the project.
        if (!ref.current.requirePermissionRevision && hasPermissionRevision(overview)) {
          update((s) => ({ ...s, requirePermissionRevision: true }));
        }
        if (!ref.current.requireDecisionWorkspace && usesDecisionWorkspaces(overview)) {
          update((s) => ({ ...s, requireDecisionWorkspace: true }));
        }
        return;
      }
      update((s) =>
        s.phase === 'ready' && s.board.workspacePath === workspace
          ? {
            ...s, settingsWorkspace: workspace, settingsOverview: overview, settingsLoading: false,
            settingsError: null, permissionError: null, compatibleSkillsError: null, decisionsError: null, googleDecisionsError: null,
          }
          : s,
      );
    } catch (reason) {
      if (seq !== settingsSeqRef.current) return;
      update((s) =>
        s.phase === 'ready' && s.board.workspacePath === workspace
          ? { ...s, settingsLoading: false, settingsError: describeError(reason) }
          : s,
      );
    }
  }

  // Settings → Providers: read the live setup info (same catalog + key
  // detection the onboarding uses) to split connected vs available providers.
  async function refreshSettingsSetup(): Promise<void> {
    if (ref.current.phase !== 'ready') return;
    const workspace = ref.current.board.workspacePath;
    const ticket = ++setupRefresh.current;
    update((s) => (s.phase === 'ready' ? { ...s, settingsSetupLoading: true } : s));
    try {
      const info = await getSetupInfo();
      if (ticket !== setupRefresh.current) return;
      update((s) => {
        if (s.phase !== 'ready' || s.view !== 'settings') return s;
        if (s.board.workspacePath !== workspace || setupWorkspaceKey(info) !== workspace) {
          return { ...s, settingsSetup: null, settingsSetupLoading: false,
            settingsSetupError: 'The workspace changed. Refresh to verify its providers.' };
        }
        return { ...s, settingsSetup: info, settingsSetupLoading: false, settingsSetupError: null };
      });
    } catch {
      if (ticket !== setupRefresh.current) return;
      update((s) => s.phase === 'ready' && s.view === 'settings'
        ? { ...s, settingsSetupLoading: false, settingsSetupError: 'Could not verify providers. Retry to refresh.' }
        : s);
    }
  }

  function narrowGlobalAccess() {
    update((s) => !s.preferences.autoAcceptPermissions ? s : {
      ...s, preferences: { ...s.preferences, autoAcceptPermissions: false },
    });
  }

  const saveShortcuts: SaveShortcuts = ({ keymapOverrides }, expected) => {
    const cur = ref.current;
    if (cur.view !== 'settings' || cur.settingsTab !== 'shortcuts' ||
        cur.board.permissions.length || cur.secretRequests.pending.length || cur.questions.pending.length ||
        document.querySelector('[aria-modal="true"]')) return 'stale';
    if (cur.preferences.autoAcceptPermissions && !storedAutoAccept()) narrowGlobalAccess();
    const saved = saveShortcutEdit(cur.preferences, expected, keymapOverrides);
    if (typeof saved === 'string') return saved;
    update((s) => ({ ...s, preferences: { ...s.preferences, keymapOverrides: saved } }));
  };

  // Preserve explicit chat and workspace choices. Only an intentional change
  // in this window may enable the global permission fallback.
  function updatePreferences(patch: Partial<UiPreferences>, requireSave = false): boolean {
    const prev = ref.current.preferences;
    let next: UiPreferences = { ...prev, ...patch };
    if (patch.openTabs && ref.current.tabSections.length) {
      next.openTabs = orderedSectionTabs(patch.openTabs, ref.current.tabSections, sectionOwnersFor(ref.current));
    }
    if (!next.snoozeTabs && next.snoozedTabs.length) next.snoozedTabs = [];
    if (patch.openTabs && next.snoozedTabs.length) {
      // An explicit reopen consumes only this exact view. Other views of
      // the same chat keep their own return times.
      const remaining = next.snoozedTabs.filter((saved) => !next.openTabs.some((tab) => tab.id === saved.id));
      if (remaining.length !== next.snoozedTabs.length) next.snoozedTabs = remaining;
    }
    const saved = savePreferenceEdit(prev, next, undefined, patch);
    if (typeof saved === 'string') {
      if (patch.autoAcceptPermissions !== undefined) {
        narrowGlobalAccess();
        pushToast('warning', 'Could not save the global default. This window will use Ask as its default.');
        return false;
      }
      if (saved === 'stale') {
        const refreshed = refreshPreferenceEdit(prev, patch);
        applyPreferencesToDocument(refreshed);
        update((s) => ({ ...s, preferences: refreshed }));
        if (!requireSave) pushToast('warning', 'Preferences changed in another window. Review them and try again.');
        return false;
      }
      if (prev.autoAcceptPermissions && !storedAutoAccept()) {
        narrowGlobalAccess();
        next.autoAcceptPermissions = false;
      }
      if (patch.snoozeTabs !== undefined) {
        pushToast('warning', 'Could not save the tab snooze setting.');
        return false;
      }
      if (requireSave) return false;
    } else {
      next = saved;
    }
    if (prev.rememberChatPanels && !next.rememberChatPanels) writeChatDocks([]);
    const enablingDesktopNotification =
      (patch.notifyAgent === true && !prev.notifyAgent) ||
      (patch.notifyPermissions === true && !prev.notifyPermissions) ||
      (patch.notifyQuestions === true && !prev.notifyQuestions) ||
      (patch.notifyErrors === true && !prev.notifyErrors);
    applyPreferencesToDocument(next);
    update((s) => ({ ...s, preferences: next }));
    // Ask for OS permission the first time a desktop notification toggle is
    // switched on (never on app start); denial is reflected inline on the
    // Notifications page instead of repeated prompts.
    if (enablingDesktopNotification) void requestNotificationPermission();
    return true;
  }

  /**
   * mod+shift+a: flip the legacy auto-accept fallback for chats without an
   * explicit per-chat access mode (T60: explicit choices are never overwritten).
   */
  function toggleAutoAcceptPermissions() {
    const next = !ref.current.preferences.autoAcceptPermissions;
    if (!updatePreferences({ autoAcceptPermissions: next })) return;
    pushToast(
      next ? 'success' : 'info',
      (next ? 'Global default set to Accept all.' : 'Global default set to Ask.') +
        (ref.current.workspaceAccess ? ' This workspace keeps its own default.' : ' Chat choices still apply.'),
    );
  }

  /**
   * T60: persist one chat's access mode. `rootSessionId` is a root session id,
   * or null for the new-thread composer bucket (moved onto the session when
   * the first prompt is adopted). Per-chat choices never mutate the global
   * `autoAcceptPermissions` preference.
   */
  function applyAccessMode(rootSessionId: string | null, mode: AccessMode): void {
    const next = setChatAccessMode(ref.current.accessModes, rootSessionId, mode);
    if (next === ref.current.accessModes) return;
    if (rootSessionId === null) rememberDraft({ access: next.new });
    else saveAccessModes(withoutPending(next));
    update((s) => ({ ...s, accessModes: next }));
  }

  function accessActionPending(): boolean {
    return !!(drainingRef.current || sendInFlightRef.current || mcpPromptBusyRef.current ||
      firstSendRef.current || automaticReplies.current.size);
  }

  function openWorkspaceAccess(fromPalette = false) {
    const cur = ref.current;
    if (cur.workspaceAccessDialog || cur.paletteOpen !== fromPalette || workspaceAccessBlocked(cur) ||
        cur.composerOwner !== state.composerOwner || cur.composerRevision !== state.composerRevision ||
        cur.workspaceAccess !== state.workspaceAccess) return;
    if (accessActionPending()) {
      pushToast('info', 'Wait for pending chat actions to finish.');
      return;
    }
    if (fromPalette) closePalette(false);
    const target: WorkspaceAccessTarget = {
      workspace: cur.board.workspacePath, owner: cur.composerOwner, revision: cur.composerRevision,
      current: cur.workspaceAccess?.enabled ?? null, global: cur.preferences.autoAcceptPermissions,
    };
    update((s) => ({ ...s, workspaceAccessDialog: target }));
  }

  function finishWorkspaceAccess(target: WorkspaceAccessTarget | null, choice?: boolean | null, confirmed = false) {
    if (!target || target !== ref.current.workspaceAccessDialog) return;
    const apply = choice !== undefined && choice !== target.current && ownsWorkspaceAccess(ref.current, target) &&
      !accessActionPending() && (!(choice ?? target.global) || confirmed);
    update((s) => ({
      ...s, workspaceAccessDialog: null, focusSignal: s.focusSignal + 1,
      ...(apply ? { workspaceAccess: choice === null ? null : { workspace: target.workspace, enabled: choice } } : {}),
    }));
    if (apply) pushToast('info', 'Workspace default · ' + workspaceAccessLabel(choice, target.global));
    else if (choice !== undefined) pushToast('info', 'Workspace access unchanged. Review the current chat and try again.');
  }

  /** T60: composer access control — change only the displayed root chat's mode. */
  function handleAccessModeChange(next: AccessMode): void {
    const cur = ref.current;
    if (cur.workspaceAccessDialog || workerParentId(cur.board) !== null) return;
    const rootId =
      cur.board.activeSessionId === null
        ? null
        : rootSessionIdFor(cur.board.sessions, cur.board.activeSessionId);
    applyAccessMode(rootId, next);
  }

  /** mod+= / mod+- / mod+0: step or reset the persisted Appearance zoom. */
  function stepZoom(direction: 1 | -1 | 0) {
    const current = ref.current.preferences.zoom;
    let next: UiPreferences['zoom'];
    if (direction === 0) {
      next = 100;
    } else {
      const index = ZOOM_OPTIONS.findIndex(([value]) => value === current);
      const target = Math.min(ZOOM_OPTIONS.length - 1, Math.max(0, index + direction));
      const option = ZOOM_OPTIONS[target];
      if (option === undefined) return;
      next = option[0];
    }
    if (next === current) return;
    updatePreferences({ zoom: next });
    pushToast('info', `Interface zoom: ${next}%.`);
  }

  // --- Notifications + sound gating (T10) ----------------------------------
  async function requestNotificationPermission(): Promise<void> {
    const result = await ensureNotificationPermission();
    update((s) =>
      s.notificationsPermission === result ? s : { ...s, notificationsPermission: result },
    );
  }

  async function notifyDesktop(
    kind: DesktopNotificationKind,
    context: NotificationContext,
  ): Promise<void> {
    // Once the OS/browser denied permission, stop trying (and never re-prompt)
    // on every event; Settings offers an explicit Retry, and enabling a
    // notification toggle asks again.
    if (ref.current.notificationsPermission === 'denied') return;
    const result = await sendDesktopNotification(kind, context);
    if (result.status === 'sent') {
      update((s) =>
        s.notificationsPermission === 'granted' ? s : { ...s, notificationsPermission: 'granted' },
      );
    } else if (result.status === 'denied') {
      update((s) =>
        s.notificationsPermission === 'denied' ? s : { ...s, notificationsPermission: 'denied' },
      );
    } else if (result.status === 'unsupported') {
      update((s) =>
        s.notificationsPermission === 'unsupported'
          ? s
          : { ...s, notificationsPermission: 'unsupported' },
      );
    }
  }

  /** Resolve the current mute chain once per event for both outputs. The
   * chime can play in the foreground, while OS notifications require focus
   * elsewhere or a hidden window. */
  function notifySessionEvent(
    kind: DesktopNotificationKind,
    context: NotificationContext,
    sessionId: string | null | undefined,
  ): void {
    const { board, overview, sessionUi, preferences: prefs } = ref.current;
    const chime = soundEnabled(prefs, kind);
    const desktop = shouldSendDesktopNotification({
      kind,
      prefs,
      windowFocused: windowFocusedRef.current,
      documentHidden: typeof document !== 'undefined' && document.hidden,
    });
    if (!chime && !desktop) return;
    if (isSessionSilenced(sessionUi, sessionId, board.sessions, board.activeSession, overview?.sessions)) return;
    if (chime) playSoundForPreferences(kind, prefs);
    if (desktop) void notifyDesktop(kind, context);
  }

  function activeSessionTitle(): string {
    const title = ref.current.board.activeSession?.title?.trim();
    return title && title.length > 0 ? title : 'Untitled session';
  }

  // Visibility only changes this profile's picker. Use the reviewed catalog,
  // never the new owner of a route after setup or a workspace transition.
  function canChangeVisibility() {
    const cur = ref.current;
    return cur.view === 'settings' && cur.settingsTab === 'models' &&
      cur.board.workspacePath === board.workspacePath && cur.board.models === board.models &&
      !cur.board.busy && !cur.compactionPending && !cur.titleModelPending && !cur.subagentModelPending &&
      !cur.generalModelPending && !settingsActionLocked(cur);
  }

  function applyVisibility(ids: readonly string[], visible: boolean): boolean {
    const hidden = ref.current.preferences.hiddenModels;
    const current = new Set(hidden);
    if (!ids.some((id) => current.has(id) === visible)) return false;
    const hiddenModels = setProviderModelsVisible(hidden, ids, visible);
    if (updatePreferences({ hiddenModels }, true)) return true;
    pushToast('warning', 'Could not save model visibility. Try again.');
    return false;
  }

  function handleToggleModelVisibility(modelId: string, providerId: string, visible: boolean) {
    if (!canChangeVisibility() || !modelId || modelId !== modelId.trim() ||
        ref.current.board.models.find((model) => model.id === modelId)?.provider !== providerId) return;
    applyVisibility([modelId], visible);
  }

  function handleShowAllModels() {
    if (!canChangeVisibility()) return;
    applyVisibility(firstModelChoices(board.models).map((model) => model.id), true);
  }

  /** Star/unstar a model in the searchable picker (persisted UI preference). */
  function handleToggleFavouriteModel(modelId: string) {
    updatePreferences({
      favouriteModels: toggleFavouriteModel(
        ref.current.preferences.favouriteModels,
        modelId,
      ),
    });
  }

  // Settings → Projects: choose a folder with the native picker, then open it
  // through the same open_workspace flow the project switcher/Home use. Errors
  // stay inline on the Projects page (and toast) so the user can retry.
  async function handleAddProjectFromSettings() {
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.settingsProjectAdding ||
      cur.workspaceBusy ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    update((s) => ({ ...s, settingsProjectAdding: true, settingsProjectError: null }));
    try {
      const picked = await pickWorkspaceDirectory();
      if (picked === null || picked.trim().length === 0) {
        update((s) => ({ ...s, settingsProjectAdding: false }));
        return;
      }
      const snapshot = await openWorkspace(picked);
      lastResyncAtRef.current = Date.now();
      lastTurnCountRef.current = 0;
      lastSessionKeyRef.current = null;
      const sameSession =
        (snapshot.session?.id ?? null) === ref.current.board.activeSessionId;
      const nextDraft = sameSession
        ? ref.current.draft
        : draftForSession(snapshot.session?.id ?? null);
      update((s) => ({
        ...s,
        board: stateFromSnapshot(snapshot, undefined, { fresh: true }),
        draft: nextDraft,
        historyCursor: sameSession ? s.historyCursor : null,
        historyDraft: sameSession ? s.historyDraft : '',
        settingsProjectAdding: false,
        settingsProjectError: null,
        workspaceAccess: null, // Reopening even the same folder starts a new lifetime.
        workspaceOpen: false,
        workspaceBusy: false,
        workspaceError: null,
        startupError: '',
        phase: 'ready',
        view: 'workbench',
        workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
        followLatest: true,
        showJump: false,
        composerMenu: null,
        focusSignal: s.focusSignal + 1,
      }));
      void refreshProjects(true);
      void refreshHomeOverview(true);
      if (snapshot.session === null) offerProjectWorktree();
      pushToast('success', `Opened ${workspaceBasename(snapshot.workspace_path)}.`);
    } catch (reason) {
      const message = describeError(reason);
      update((s) => ({ ...s, settingsProjectAdding: false, settingsProjectError: message }));
      pushToast('error', `Could not open project: ${message}`);
    }
  }

  // Only the main Settings visit for this workspace can authorize an edit.
  // An operation may own the pending lock until its reply has been checked.
  function permissionPageLocked(s: AppState, action?: string) {
    const workspace = state.board.workspacePath;
    const overview = s.settingsOverview;
    return !isTauri() || s.view !== 'settings' || s.settingsTab !== 'permissions' ||
      s.permissionVisit !== state.permissionVisit || s.composerOwner !== state.composerOwner ||
      s.selectionRevision !== state.selectionRevision || !sameSetupDraft(state, s.board) ||
      !validAccessWorkspace(workspace) || s.settingsWorkspace !== workspace ||
      !overview || overview !== state.settingsOverview || !permissionWorkspaceMatches(overview, workspace) ||
      s.settingsLoading || s.settingsError !== null || s.board.busy || runningSessionIdsOf(s.board).length > 0 ||
      s.worktreeBusy !== null || s.paletteOpen || s.compactionPending || s.autoResumePending ||
      s.websearchProviderPending || settingsChangeLocked(s) ||
      (s.permissionPending !== null && s.permissionPending !== action);
  }

  // The project commands share the permission lock but never rebuild
  // the global config or change a chat's access mode.
  function projectApprovals(): ProjectApprovalControls | undefined {
    if (!isTauri() || state.view !== 'settings' || state.settingsTab !== 'permissions') return undefined;
    const workspace = state.board.workspacePath;
    const action = 'project-approvals';
    const locked = (s: AppState) => permissionPageLocked(s, action);
    async function run<T>(request: () => Promise<T>): Promise<T | null> {
      if (locked(ref.current) || ref.current.permissionPending !== null) return null;
      const sequence = settingsSeqRef.current;
      update((s) => ({ ...s, permissionPending: action }));
      try {
        const result = await request();
        return sequence === settingsSeqRef.current && ref.current.permissionPending === action &&
          !locked(ref.current) ? result : null;
      } catch {
        return null;
      } finally {
        update((s) => s.permissionPending === action ? { ...s, permissionPending: null } : s);
      }
    }
    return {
      workspace, owner: state.composerOwner + '/' + state.selectionRevision,
      locked: locked(state), pending: state.permissionPending === action,
      preview: () => run(() => previewProjectApprovals(workspace)),
      forget: (id, group) => run(() => forgetProjectApprovals(workspace, id, group)),
    };
  }

  async function savePermission(change: PermissionChange): Promise<boolean> {
    const cur = ref.current;
    const { action, effect } = change;
    const revision = permissionRevision(cur.settingsOverview, cur.requirePermissionRevision);
    if (permissionPageLocked(cur) || cur.permissionError || !revision ||
        !canChangePermission(cur.settingsOverview, revision, change)) return false;

    const workspace = cur.board.workspacePath;
    const sequence = ++settingsSeqRef.current;
    update((s) => ({ ...s, permissionPending: action }));
    let receipt: SettingsOverview | undefined;
    try {
      // Pick exactly one command. In particular, a rejected revision must
      // never cause another write through an old unchecked endpoint.
      if (revision === 'legacy') {
        receipt = change.kind === 'mode' ? await setPermission(action, effect)
          : change.kind === 'add' ? await addPermissionRule(action, change.pattern, effect)
          : await removePermissionRule(action, change.pattern, effect);
      } else {
        const request = { workspace_path: workspace, revision, action, effect };
        receipt = change.kind === 'mode'
          ? await setPermissionHere({ ...request, replace_patterns: change.replaceRevision !== undefined })
          : change.kind === 'add' ? await addPermissionRuleHere({ ...request, pattern: change.pattern })
          : await removePermissionRuleHere({ ...request, pattern: change.pattern });
      }
      if (sequence !== settingsSeqRef.current || permissionPageLocked(ref.current, action) ||
          ref.current.permissionPending !== action || !receipt ||
          receipt.config_path !== cur.settingsOverview?.config_path || !permissionWorkspaceMatches(receipt, workspace) ||
          !confirmsPermission(receipt, revision, change, cur.settingsOverview)) return false;
      const overview = receipt;
      update((s) => ({ ...s, settingsOverview: overview, permissionPending: null, permissionError: null }));
      const label = permissionLabel(action);
      pushToast('success', change.kind === 'mode' ? label + ' permission set to ' + permissionEffectLabel(effect) + '.'
        : change.kind === 'add' ? 'Saved a pattern rule for ' + label + '.' : 'Removed a pattern rule for ' + label + '.');
      return true;
    } catch {
      // Host errors can quote a private path, pattern or command.
      return false;
    } finally {
      if (ref.current.permissionPending === action) {
        update((s) => ({
          ...s, permissionPending: null,
          requirePermissionRevision: s.requirePermissionRevision || hasPermissionRevision(receipt ?? null),
          permissionError: s.settingsOverview === cur.settingsOverview && s.board.workspacePath === workspace
            ? 'Could not verify the permission change. Refresh the rules before trying again.'
            : s.permissionError,
        }));
      }
    }
  }

  function handleSetProviderVisibility(providerId: string, visible: boolean, review: ModelGroupReview) {
    if (!canChangeVisibility()) return;
    const ids = reviewedModelGroup(ref.current.board.models, providerId, review);
    if (!ids || !applyVisibility(ids, visible)) return;
    const matching = review.query.trim() || review.price !== 'all' ? 'matching ' : '';
    const count = ids.length + ' ' + matching + providerLabel(providerId) + (ids.length === 1 ? ' model' : ' models');
    pushToast('success', count + (visible ? ' shown.' : ' hidden.'));
  }

  // The runtime can reload only while idle. Keep all switches at their
  // last confirmed values and serialize saves across these preferences.
  async function saveToolOptIn(
    key: ToolOptIn, enabled: boolean, review?: { workspace: string; overview: SettingsOverview | null },
  ) {
    const cur = ref.current;
    if (cur.view !== 'settings' || settingsActionLocked(cur) || cur.toolOptInPending ||
        cur.artifactsPending || cur.formatPending || cur.settingsLoading ||
        cur.board.busy || runningSessionIdsOf(cur.board).length ||
        !hasOptInState(cur.settingsOverview, key) || cur.settingsOverview?.[key] === enabled) return;

    const scoped = key === 'compatible_skills' || key === 'google_decisions' || key === 'openai_decisions';
    if (scoped && (!review || review.workspace !== cur.board.workspacePath ||
        review.overview !== cur.settingsOverview || scopedOptInLocked(cur, key))) return;
    const { veto, error, label } = TOOL_OPT_INS[key];
    if (error === 'localFeatureError' && (cur.settingsError || !cur.board.workspacePath)) return;
    const sequence = ++settingsSeqRef.current;
    update((s) => ({ ...s, toolOptInPending: true, [error]: null }));
    try {
      const saved = await (key === 'session_control' ? setSessionControl(enabled)
        : key === 'openai_decisions' && !cur.requireDecisionWorkspace ? setOpenaiDecisions(enabled)
        : key === 'openai_decisions' ? setOpenaiDecisionsHere(cur.board.workspacePath, enabled)
        : key === 'google_decisions' ? setGoogleDecisions(cur.board.workspacePath, enabled)
        : key === 'compatible_skills' ? setCompatibleSkills(cur.board.workspacePath, enabled)
        : setLocalFeature(cur.board.workspacePath, key, enabled));
      if (!cur.requireDecisionWorkspace && usesDecisionWorkspaces(saved)) {
        update((s) => ({ ...s, requireDecisionWorkspace: true }));
        if (key === 'openai_decisions') {
          void refreshSettingsOverview();
          return;
        }
      }
      const valid = scoped
        ? scopedOptInMatches(saved, key, cur.board.workspacePath, cur.requireDecisionWorkspace)
        : hasOptInState(saved, key);
      if (!valid || saved[key] !== enabled ||
          (key === 'openai_decisions' && cur.settingsOverview?.decisions_blocked !== undefined &&
            saved.decisions_blocked === undefined)) throw new Error();
      if (key === 'compatible_skills') refreshSkillChoices(cur.board.workspacePath);
      if (settingsSeqRef.current !== sequence || ref.current.board.workspacePath !== cur.board.workspacePath ||
          (key === 'openai_decisions' && ref.current.requireDecisionWorkspace !== cur.requireDecisionWorkspace) ||
          (scoped && ref.current.settingsOverview !== review?.overview)) {
        // A project's veto must never appear in another workspace.
        void refreshSettingsOverview();
        return;
      }
      update((s) => ({
        ...s,
        settingsOverview: s.settingsOverview && {
          ...s.settingsOverview,
          [key]: enabled,
          ...(saved[veto] === undefined ? {} : { [veto]: saved[veto] }),
          ...(key === 'compatible_skills'
            ? { compatible_skill_rows: enabled && !saved[veto] ? saved.compatible_skill_rows : [] } : {}),
        },
      }));
    } catch {
      if (ref.current.board.workspacePath === cur.board.workspacePath &&
          (!scoped || settingsSeqRef.current === sequence)) {
        const hint = error === 'localFeatureError' || key === 'compatible_skills'
          ? 'Finish any running chats and check your global config before trying again.'
          : 'Finish any running turns and try again.';
        update((s) => ({ ...s, [error]: 'Could not save ' + label + '. ' + hint }));
      }
    } finally {
      update((s) => ({ ...s, toolOptInPending: false }));
    }
  }

  function scopedOptInLocked(s: AppState, key: ScopedOptIn): boolean {
    const tab = key === 'compatible_skills' ? 'skills' : 'preferences';
    return s.view !== 'settings' || s.settingsTab !== tab || compactionLocked(s) ||
      s.compactionPending || s.autoResumePending || s.websearchProviderPending || s.board.busy ||
      runningSessionIdsOf(s.board).length > 0 || s.settingsLoading || s.settingsError !== null ||
      s.settingsWorkspace !== s.board.workspacePath ||
      !scopedOptInMatches(s.settingsOverview, key, s.board.workspacePath, s.requireDecisionWorkspace);
  }

  // A failed menu refresh must never keep a disabled or removed skill
  // selectable. Preserve the other groups while reading the current owner.
  function refreshSkillChoices(workspace: string) {
    update((s) => s.board.workspacePath === workspace && s.composerMenu?.skills?.length
      ? { ...s, composerMenu: { ...s.composerMenu, skills: [] } } : s);
    composerMenuAtRef.current = 0;
    void refreshComposerMenu(true);
  }

  async function handleSetLocalArtifacts(enabled: boolean) {
    const cur = ref.current;
    if (cur.view !== 'settings' || settingsActionLocked(cur) || cur.artifactsPending || cur.toolOptInPending ||
        cur.settingsLoading || cur.board.busy || runningSessionIdsOf(cur.board).length ||
        cur.settingsOverview?.local_artifacts === undefined ||
        cur.settingsOverview.local_artifacts === enabled) return;
    const sequence = ++settingsSeqRef.current;
    update((s) => ({ ...s, artifactsPending: true, artifactsError: null }));
    try {
      const saved = await setLocalArtifacts(enabled);
      if (saved.local_artifacts !== enabled) throw new Error();
      // Patch only this global setting. Never replace another project's
      // model, permission, or MCP overview with an older response.
      update((s) => ({
        ...s, settingsOverview: s.settingsOverview && { ...s.settingsOverview, local_artifacts: enabled },
      }));
      if (settingsSeqRef.current !== sequence) void refreshSettingsOverview();
    } catch {
      update((s) => ({ ...s, artifactsError: 'Could not change local artifacts. Finish any running turns and try again.' }));
    } finally {
      update((s) => ({ ...s, artifactsPending: false }));
    }
  }

  async function handleSetFormatOnEdit(enabled: boolean) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.formatPending || cur.toolOptInPending || cur.board.busy ||
        cur.settingsOverview === null || cur.settingsOverview.format_on_edit === enabled ||
        isUpdateInFlight(cur.update.phase)) return;
    settingsSeqRef.current += 1;
    update((s) => ({ ...s, formatPending: true }));
    try {
      const saved = await setFormatOnEdit(enabled);
      update((s) => ({
        ...s,
        settingsOverview: s.settingsOverview && s.board.workspacePath === cur.board.workspacePath
          ? { ...s.settingsOverview, format_on_edit: saved.format_on_edit, formatter_count: saved.formatter_count }
          : s.settingsOverview,
      }));
      pushToast('success', enabled ? 'Format on edit enabled' : 'Format on edit disabled');
    } catch {
      pushToast('error', 'Could not change formatting. Wait for the current work to finish and try again.');
    } finally {
      update((s) => ({ ...s, formatPending: false }));
    }
  }

  // Settings → Preferences: T90 background-shell auto-resume. The host
  // persists the global `auto_resume` key and applies it immediately without
  // rebuilding the runtime or cancelling any turn, so this works while a turn
  // is running; a pending debounce re-checks the flag before starting.
  async function handleSetAutoResume(enabled: boolean) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.autoResumePending || isUpdateInFlight(cur.update.phase)) {
      return;
    }
    if (enabled === (cur.settingsOverview?.auto_resume ?? true)) return;
    settingsSeqRef.current += 1; // invalidate any in-flight overview refresh
    update((s) => ({ ...s, autoResumePending: true, autoResumeError: null }));
    try {
      const overview = await setAutoResume(enabled);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        autoResumePending: false,
        autoResumeError: null,
      }));
      pushToast(
        'success',
        enabled
          ? 'Background shells will auto-resume idle chats.'
          : 'Background shell auto-resume is off; results wait for your next message.',
      );
    } catch (reason) {
      const message = describeError(reason);
      update((s) => ({ ...s, autoResumePending: false, autoResumeError: message }));
      pushToast('error', `Could not update background auto-resume: ${message}`);
    }
  }

  // Settings → Preferences → Web search: T116 default provider preference.
  // The host persists `[websearch] provider` in the global config; the
  // `websearch` tool and `test_websearch` read the global config live, so no
  // runtime rebuild, restart or idle turn is required. Optimistic: the select
  // shows the chosen provider immediately and rolls back to the previous
  // overview if the save fails (inline error + toast).
  async function handleSetWebsearchProvider(next: WebsearchProviderId) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.websearchProviderPending || isUpdateInFlight(cur.update.phase)) {
      return;
    }
    const provider = normalizeWebsearchProvider(next);
    const previous = cur.settingsOverview;
    if (previous === null || provider === previous.websearch_provider) return;
    settingsSeqRef.current += 1; // invalidate any in-flight overview refresh
    update((s) => ({
      ...s,
      settingsLoading: false,
      websearchProviderPending: true,
      websearchProviderError: null,
      settingsOverview:
        s.settingsOverview === null
          ? s.settingsOverview
          : { ...s.settingsOverview, websearch_provider: provider },
    }));
    try {
      const overview = await setWebsearchProvider(provider);
      update((s) => ({
        ...s,
        // Merge only this preference. Another settings command may have
        // finished, or the workspace may have changed, during the IPC call.
        settingsOverview: s.settingsOverview && {
          ...s.settingsOverview,
          websearch_provider: overview.websearch_provider,
        },
        websearchProviderPending: false,
        websearchProviderError: null,
      }));
      pushToast(
        'success',
        overview.websearch_provider === 'off'
          ? 'Built-in web search is off for all projects.'
          : `Web search provider set to ${websearchProviderLabel(overview.websearch_provider)}. Applies to the next search in desktop, TUI and CLI.`,
      );
    } catch (reason) {
      const message = describeError(reason);
      update((s) => ({
        ...s,
        settingsOverview: s.settingsOverview && {
          ...s.settingsOverview,
          websearch_provider: previous.websearch_provider,
        },
        websearchProviderPending: false,
        websearchProviderError: message,
      }));
      pushToast('error', `Could not update the web search provider: ${message}`);
    }
  }

  // Settings → Models: dedicated title-generation model (T19). The host writes
  // the global `title_model` and rebuilds/adopts the runtime so the active
  // session's detached titler uses the chosen provider/model; the main chat
  // model, mode and transcript are untouched (and a running turn refuses the
  // change). `null` = Automatic.
  async function handleSetTitleModel(model: string | null) {
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.compactionPending ||
      cur.titleModelPending ||
      cur.subagentModelPending ||
      cur.generalModelPending ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (cur.board.busy) {
      update((s) => ({
        ...s,
        titleModelError:
          'A turn is running — stop it or wait for it to finish before changing the title-generation model.',
      }));
      return;
    }
    const normalized = model !== null && model.trim().length > 0 ? model.trim() : null;
    if (normalized === (cur.settingsOverview?.title_model ?? null)) return;
    settingsSeqRef.current += 1; // invalidate any in-flight refresh
    update((s) => ({ ...s, titleModelPending: true, titleModelError: null }));
    try {
      const overview = await setTitleModel(normalized);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        titleModelPending: false,
        titleModelError: null,
      }));
      pushToast(
        'success',
        normalized === null
          ? 'Title generation set to Automatic.'
          : `Title generation model set to ${titleModelLabel(cur.board.models, normalized)}.`,
      );
    } catch (reason) {
      const message = describeError(reason);
      update((s) => ({ ...s, titleModelPending: false, titleModelError: message }));
      pushToast('error', `Could not update the title-generation model: ${message}`);
    }
  }

  function settingsChangeLocked(s: AppState): boolean {
    return !s.board.workspacePath || settingsActionLocked(s) || s.titleModelPending || s.subagentModelPending ||
      s.generalModelPending || s.toolOptInPending || s.artifactsPending || s.formatPending ||
      !!s.sendingTurnId || s.board.cancelling;
  }

  function compactionLocked(s: AppState): boolean {
    return settingsChangeLocked(s) || !!s.permissionPending;
  }

  const applyingSettings = useRef(false);

  function importBlocked(s: AppState): boolean {
    return s.view !== 'settings' || s.settingsTab !== 'models' || compactionLocked(s) ||
      s.compactionPending || s.autoResumePending || s.websearchProviderPending || s.board.busy ||
      runningSessionIdsOf(s.board).length > 0 || s.settingsLoading || s.settingsError !== null ||
      !s.settingsOverview || s.settingsWorkspace !== s.board.workspacePath;
  }

  function beginSettingsImport(): symbol | null {
    const cur = ref.current;
    if (cur.openCodeImport || applyingSettings.current || importBlocked(cur) || !isTauri() ||
        state.settingsOverview !== cur.settingsOverview || state.board.workspacePath !== cur.board.workspacePath) return null;
    const owner = Symbol();
    update((s) => ({ ...s, openCodeImport: owner }));
    return owner;
  }

  async function importSettings(owner: symbol, reviewId: string, selected: OpenCodeSettingKey[]) {
    const cur = ref.current;
    if (cur.openCodeImport !== owner || importBlocked(cur) || applyingSettings.current || !selected.length) return false;
    applyingSettings.current = true;
    const sequence = ++settingsSeqRef.current;
    try {
      const overview = await applyOpenCodeSettings(cur.board.workspacePath, reviewId, selected);
      if (ref.current.openCodeImport !== owner || sequence !== settingsSeqRef.current ||
          !overview || typeof overview.config_path !== 'string' || overview.config_path !== cur.settingsOverview?.config_path ||
          !Array.isArray(overview.custom_agents) || !Array.isArray(overview.custom_agent_notices) ||
          (overview.compaction !== undefined && !validCompaction(overview.compaction))) return false;
      update((s) => ({
        ...s, openCodeImport: null, settingsOverview: overview,
        titleModelError: null, generalModelError: null, subagentModelError: null,
      }));
      pushToast('success', selected.length === 1 ? 'Updated 1 global setting.' : 'Updated ' + selected.length + ' global settings.');
      void syncWorkspace(true, false, 'Your settings were saved. Could not refresh the workspace.');
      return true;
    } catch {
      // Never forward provider, configuration or picker errors into the UI.
      return false;
    } finally {
      applyingSettings.current = false;
    }
  }

  async function saveCompaction(
    workspace: string, expected: CompactionSettings, next: CompactionSettings,
  ): Promise<CompactionResult> {
    const cur = ref.current;
    if (cur.view !== 'settings' || cur.settingsTab !== 'models' || workspace !== cur.board.workspacePath ||
        cur.settingsWorkspace !== workspace || cur.settingsOverview?.compaction?.saved !== expected ||
        cur.settingsError || cur.settingsLoading) return 'changed';
    if (compactionLocked(cur) || cur.compactionPending || cur.board.busy || runningSessionIdsOf(cur.board).length) {
      return 'busy';
    }
    const sequence = ++settingsSeqRef.current;
    update((s) => ({ ...s, compactionPending: true }));
    try {
      const { compaction } = await setCompaction(workspace, expected, next);
      const accepted = validCompaction(compaction) && sameCompaction(compaction.saved, next);
      // Refresh the context meter even if another Settings refresh raced the
      // reply. Preserve any display switch or draft edit made during the save.
      if (accepted && sameComposerOrigin(cur.board, ref.current.board)) void resync(true);
      if (!accepted || sequence !== settingsSeqRef.current || workspace !== ref.current.board.workspacePath) {
        void refreshSettingsOverview();
        return 'changed';
      }
      update((s) => ({
        ...s,
        settingsOverview: s.settingsOverview && { ...s.settingsOverview, compaction },
      }));
      return 'saved';
    } catch {
      if (sequence === settingsSeqRef.current && workspace === ref.current.board.workspacePath) {
        void refreshSettingsOverview();
      }
      return 'failed';
    } finally {
      update((s) => ({ ...s, compactionPending: false }));
    }
  }

  // Settings → Models: subagent (Explore) model (T41). The host writes the
  // global `[agents.explore] model` and rebuilds/adopts the runtime so Explore
  // subagents (plus compaction and Automatic titling) use the chosen
  // provider/model; the main chat model, mode, transcript and an explicit
  // title-generation override are untouched (a running turn refuses the
  // change). `null` = Automatic (the chat model).
  async function handleSetSubagentModel(model: string | null) {
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.compactionPending ||
      cur.titleModelPending ||
      cur.subagentModelPending ||
      cur.generalModelPending ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (cur.board.busy) {
      update((s) => ({
        ...s,
        subagentModelError:
          'A turn is running — stop it or wait for it to finish before changing the Explore subagent model.',
      }));
      return;
    }
    const trimmed = model !== null ? model.trim() : '';
    if (trimmed.length > 0) {
      const invalid = validateSubagentModel(trimmed);
      if (invalid !== null) {
        update((s) => ({ ...s, subagentModelError: invalid }));
        return;
      }
    }
    const normalized = trimmed.length > 0 ? trimmed : null;
    if (normalized === (cur.settingsOverview?.subagent_model ?? null)) return;
    settingsSeqRef.current += 1; // invalidate any in-flight refresh
    update((s) => ({ ...s, subagentModelPending: true, subagentModelError: null }));
    try {
      const overview = await setSubagentModel(normalized);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        subagentModelPending: false,
        subagentModelError: null,
      }));
      pushToast(
        'success',
        normalized === null
          ? 'Explore subagent model set to Automatic.'
          : `Explore subagent model set to ${subagentModelLabel(cur.board.models, normalized)}.`,
      );
    } catch (reason) {
      const message = describeError(reason);
      update((s) => ({ ...s, subagentModelPending: false, subagentModelError: message }));
      pushToast('error', `Could not update the Explore subagent model: ${message}`);
    }
  }

  // Settings → Models: write-capable General subagent model (T47). The host
  // writes the global `[agents.general] model` and rebuilds/adopts the runtime
  // so the `subagent` tool's `agent: "general"` child uses the chosen
  // provider/model; the main chat model, mode, transcript, Explore, title
  // generation and compaction are untouched (a running turn refuses the
  // change). `null` = Automatic (the chat model).
  async function handleSetGeneralModel(model: string | null) {
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.compactionPending ||
      cur.titleModelPending ||
      cur.subagentModelPending ||
      cur.generalModelPending ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (cur.board.busy) {
      update((s) => ({
        ...s,
        generalModelError:
          'A turn is running — stop it or wait for it to finish before changing the general subagent model.',
      }));
      return;
    }
    const trimmed = model !== null ? model.trim() : '';
    if (trimmed.length > 0) {
      const invalid = validateGeneralModel(trimmed);
      if (invalid !== null) {
        update((s) => ({ ...s, generalModelError: invalid }));
        return;
      }
    }
    const normalized = trimmed.length > 0 ? trimmed : null;
    if (normalized === (cur.settingsOverview?.general_model ?? null)) return;
    settingsSeqRef.current += 1; // invalidate any in-flight refresh
    update((s) => ({ ...s, generalModelPending: true, generalModelError: null }));
    try {
      const overview = await setGeneralModel(normalized);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        generalModelPending: false,
        generalModelError: null,
      }));
      pushToast(
        'success',
        normalized === null
          ? 'General subagent model set to Automatic.'
          : `General subagent model set to ${generalModelLabel(cur.board.models, normalized)}.`,
      );
    } catch (reason) {
      const message = describeError(reason);
      update((s) => ({ ...s, generalModelPending: false, generalModelError: message }));
      pushToast('error', `Could not update the General subagent model: ${message}`);
    }
  }

  // MCP server management (T13). Each handler writes the global config on the
  // host, reconnects MCP servers live and resolves with the refreshed overview;
  // a running turn refuses the change cleanly. Handlers return the error
  // message (or null on success) so the add/edit and remove dialogs can keep
  // an inline error visible; toasts report the outcome either way.
  async function handleUpsertMcpServer(input: McpServerInput): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      const message = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', message);
      return message;
    }
    if (cur.board.busy) {
      const message = 'A turn is running — stop it before changing MCP servers.';
      pushToast('error', message);
      return message;
    }
    settingsSeqRef.current += 1;
    try {
      const overview = await upsertMcpServer(input);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        settingsLoading: false,
        settingsError: null,
      }));
      pushToast(
        'success',
        input.originalName ? `MCP server ${input.name} updated.` : `MCP server ${input.name} added.`,
      );
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not save the MCP server: ${message}`);
      return message;
    }
  }

  async function handleDeleteMcpServer(name: string): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      return 'Settings are read-only right now; try again in a moment.';
    }
    if (cur.board.busy) {
      return 'A turn is running — stop it before changing MCP servers.';
    }
    settingsSeqRef.current += 1;
    try {
      const overview = await deleteMcpServer(name);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        settingsLoading: false,
        settingsError: null,
      }));
      pushToast('success', `MCP server ${name} removed.`);
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not remove the MCP server: ${message}`);
      return message;
    }
  }

  async function handleSetMcpServerEnabled(
    name: string,
    enabled: boolean,
  ): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      return 'Settings are read-only right now; try again in a moment.';
    }
    if (cur.board.busy) {
      return 'A turn is running — stop it before changing MCP servers.';
    }
    settingsSeqRef.current += 1;
    try {
      const overview = await setMcpServerEnabled(name, enabled);
      void refreshComposerMenu(true);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        settingsLoading: false,
        settingsError: null,
      }));
      pushToast('success', `MCP server ${name} ${enabled ? 'enabled' : 'disabled'}.`);
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not update the MCP server: ${message}`);
      return message;
    }
  }

  // Custom command management (T79). Each handler writes one Markdown file on
  // the host (project `.opencode/commands/` or global `commands/`), resolves
  // with the refreshed overview and forces the composer menu to reload so the
  // slash palette includes the change immediately. Saving/deleting is allowed
  // while a turn runs: the command list is read live and running turns are not
  // touched (only future prompts see the change). Returns the clean host error
  // (or null on success) so the editor/delete dialogs can show it inline.
  async function handleSaveCustomCommand(input: CustomCommandInput): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      const message = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', message);
      return message;
    }
    settingsSeqRef.current += 1;
    try {
      const overview = await saveCustomCommand(input);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        settingsLoading: false,
        settingsError: null,
      }));
      composerMenuAtRef.current = 0;
      void refreshComposerMenu(true);
      const scopeLabel = input.scope === 'project' ? 'project' : 'global';
      pushToast('success', `Command /${input.name.trim()} saved to ${scopeLabel} commands.`);
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not save the command: ${message}`);
      return message;
    }
  }

  async function handleDeleteCustomCommand(
    name: string,
    scope: CustomCommandScope,
  ): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      const message = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', message);
      return message;
    }
    settingsSeqRef.current += 1;
    try {
      const overview = await deleteCustomCommand(name, scope);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        settingsLoading: false,
        settingsError: null,
      }));
      composerMenuAtRef.current = 0;
      void refreshComposerMenu(true);
      pushToast('success', `Command /${name} deleted from ${scope} commands.`);
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not delete the command: ${message}`);
      return message;
    }
  }

  // Custom agent management (T82). Each handler writes one Markdown file on
  // the host (project `.opencode/agents/` or global `agents/`), resolves with
  // the refreshed overview, triggers a bootstrap resync so the composer agent
  // picker and `@Agents` list pick up the rebuilt runtime when idle, and
  // reloads the composer menu. Saving/deleting while a turn runs is allowed:
  // the turn keeps running, the next turn uses the new definition, and the
  // host defers the displayed-runtime refresh to the next idle snapshot.
  // Returns the clean host error (or null on success) so the editor/delete
  // dialogs can show it inline.
  async function handleSaveCustomAgent(input: CustomAgentInput): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      const message = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', message);
      return message;
    }
    const wasBusy = cur.board.busy;
    settingsSeqRef.current += 1;
    try {
      const overview = await saveCustomAgent(input);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        settingsLoading: false,
        settingsError: null,
      }));
      composerMenuAtRef.current = 0;
      void refreshComposerMenu(true);
      void resync();
      const scopeLabel = input.scope === 'project' ? 'project' : 'global';
      pushToast(
        'success',
        wasBusy
          ? `Agent ${input.name.trim()} saved to ${scopeLabel} agents. The next turn uses it; the picker and tool schema refresh when this turn finishes.`
          : `Agent ${input.name.trim()} saved to ${scopeLabel} agents.`,
      );
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not save the agent: ${message}`);
      return message;
    }
  }

  async function handleDeleteCustomAgent(
    name: string,
    scope: CustomAgentScope,
  ): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      const message = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', message);
      return message;
    }
    const wasBusy = cur.board.busy;
    settingsSeqRef.current += 1;
    try {
      const overview = await deleteCustomAgent(name, scope);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        settingsLoading: false,
        settingsError: null,
      }));
      composerMenuAtRef.current = 0;
      void refreshComposerMenu(true);
      void resync();
      pushToast(
        'success',
        wasBusy
          ? `Agent ${name} deleted from ${scope} agents. The next turn uses the new setup; the picker and tool schema refresh when this turn finishes.`
          : `Agent ${name} deleted from ${scope} agents.`,
      );
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not delete the agent: ${message}`);
      return message;
    }
  }

  // Custom skill management (T86). Each handler writes one
  // `.opencode/skills/<id>/SKILL.md` (project) or `skills/<id>/SKILL.md`
  // (global) file on the host, resolves with the refreshed overview, forces
  // the composer menu to reload so `@Skills` includes the change immediately
  // (the host also reads skills live for the menu), and triggers a bootstrap
  // resync so the idle runtime's `skill` tool registry and prompt listing pick
  // up the change. Saving/deleting while a turn runs is allowed: the turn
  // keeps running and the next turn uses the saved skill; the host applies the
  // deferred displayed-runtime refresh on the next idle snapshot. Returns the
  // clean host error (or null on success) so the editor/delete dialogs can show
  // it inline.
  function applySkillEdit(workspace: string, sequence: number, overview: SettingsOverview): boolean {
    refreshSkillChoices(workspace);
    if (sequence !== settingsSeqRef.current || ref.current.board.workspacePath !== workspace ||
        (overview.compatible_skills_workspace !== undefined && overview.compatible_skills_workspace !== workspace)) {
      void refreshSettingsOverview();
      return false;
    }
    update((s) => ({ ...s, settingsOverview: overview, settingsLoading: false, settingsError: null }));
    void resync();
    return true;
  }

  async function handleSaveCustomSkill(input: CustomSkillInput): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase) ||
        cur.toolOptInPending || cur.board.workspacePath !== board.workspacePath ||
        cur.settingsWorkspace !== board.workspacePath) {
      const message = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', message);
      return message;
    }
    const wasBusy = cur.board.busy;
    const sequence = ++settingsSeqRef.current;
    try {
      const overview = await saveCustomSkill(input);
      if (!applySkillEdit(cur.board.workspacePath, sequence, overview)) return null;
      const scopeLabel = input.scope === 'project' ? 'project' : 'global';
      pushToast(
        'success',
        wasBusy
          ? `Skill @${input.id.trim()} saved to ${scopeLabel} skills. @Skills updates now; the skill tool and prompt listing refresh when this turn finishes.`
          : `Skill @${input.id.trim()} saved to ${scopeLabel} skills.`,
      );
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not save the skill: ${message}`);
      return message;
    }
  }

  async function handleDeleteCustomSkill(id: string, scope: CustomSkillScope): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase) ||
        cur.toolOptInPending || cur.board.workspacePath !== board.workspacePath ||
        cur.settingsWorkspace !== board.workspacePath) {
      const message = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', message);
      return message;
    }
    const wasBusy = cur.board.busy;
    const sequence = ++settingsSeqRef.current;
    try {
      const overview = await deleteCustomSkill(id, scope);
      if (!applySkillEdit(cur.board.workspacePath, sequence, overview)) return null;
      pushToast(
        'success',
        wasBusy
          ? `Skill @${id} deleted from ${scope} skills. @Skills updates now; the skill tool and prompt listing refresh when this turn finishes.`
          : `Skill @${id} deleted from ${scope} skills.`,
      );
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not delete the skill: ${message}`);
      return message;
    }
  }

  // Explicit OpenCode `opencode.json`/`.jsonc` MCP import (T29). The MCP panel
  // owns the file picker + secret-free preview review; this handler applies the
  // reviewed selection through the host's guarded write/reconnect path (the
  // host re-reads and re-validates the file, replaces only the selected
  // servers and refuses a running turn), then updates the overview and toasts.
  // Returns the clean host error so the review dialog can keep it inline.
  async function handleApplyOpencodeMcpImport(
    path: string,
    names: string[],
  ): Promise<string | null> {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      const message = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', message);
      return message;
    }
    if (cur.board.busy) {
      const message = 'A turn is running — stop it before changing MCP servers.';
      pushToast('error', message);
      return message;
    }
    if (names.length === 0) {
      return 'Select at least one MCP server to import.';
    }
    settingsSeqRef.current += 1;
    try {
      const result = await applyOpencodeMcpImport(path, names);
      // Apply itself returns only names; refresh the overview separately (it
      // reconnects live and reflects replaced entries) so the MCP list and
      // config state stay in sync without the apply response carrying URLs.
      let overview: SettingsOverview | null = null;
      let refreshError: string | null = null;
      try {
        overview = await getSettingsOverview();
      } catch (reason) {
        refreshError = describeError(reason);
      }
      update((s) => ({
        ...s,
        settingsOverview: overview ?? s.settingsOverview,
        settingsLoading: false,
        settingsError: refreshError ?? (overview !== null ? null : s.settingsError),
      }));
      const count = result.imported.length;
      pushToast('success', `Imported ${count} MCP ${count === 1 ? 'server' : 'servers'}.`);
      if (refreshError !== null) {
        pushToast('error', `Could not refresh MCP servers: ${refreshError}`);
      }
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not import MCP servers: ${message}`);
      return message;
    }
  }

  // --- T67: MCP OAuth sign-in / sign-out / retry ----------------------------
  // The host validates and opens the system browser, then resolves
  // `start_mcp_oauth` immediately with `{auth: 'pending'}`; completion or
  // failure arrives on `mcp-auth-changed` (handleMcpAuthEvent) and in the
  // refreshed overview. Tokens and client secrets never reach the webview.
  function applyMcpAuthRow(server: string, auth: McpAuthState, authMessage: string | null) {
    update((s) => {
      if (s.settingsOverview === null) return s;
      let changed = false;
      const mcp_servers = s.settingsOverview.mcp_servers.map((row) => {
        if (row.name !== server || (row.auth === auth && row.auth_message === authMessage)) {
          return row;
        }
        changed = true;
        return { ...row, auth, auth_message: authMessage };
      });
      return changed ? { ...s, settingsOverview: { ...s.settingsOverview, mcp_servers } } : s;
    });
  }

  function handleMcpAuthEvent(event: McpAuthChangedEvent): void {
    applyMcpAuthRow(event.server, event.auth, event.auth_message);
    if (event.auth === 'authorized' || event.auth === 'error') {
      catalogRefresh.current?.reconnected();
    }
    if (event.auth === 'authorized') {
      pushToast('success', `Signed in to ${event.server}.`);
      // The host reconnected the runtime before emitting, so the refresh picks
      // up the live connection, tool counts and final auth state.
      void refreshSettingsOverview();
    } else if (event.auth === 'error') {
      pushToast('error', event.auth_message ?? `MCP sign-in failed for ${event.server}.`);
      void refreshSettingsOverview();
    } else if (event.auth === 'pending') {
      void refreshSettingsOverview();
    }
  }

  // --- T87: live MCP catalog changes ----------------------------------------
  function handleMcpCatalogEvent(event: McpCatalogChangedEvent): void {
    catalogRefresh.current?.changed(event.change);
  }

  // --- T105: real workspace filesystem watcher ------------------------------
  // `workspace-files-changed` arrives once per debounced host batch for the
  // active workspace. This handler validates/matches the payload, ignores other
  // workspaces and closed surfaces, and bumps per-surface refresh signals:
  //  * FileViewer: 80 ms debounce (merging matches) → `fileViewerWatch`; the
  //    viewer confirms with its T83 stat probe and auto-refreshes text or marks
  //    media/removed stale.
  //  * Files tree: 150 ms debounce → `filesWatchTick` → FilesPanel refetches
  //    `list_workspace_tree` in place (expanded dirs/selection kept).
  //  * Quick Open / palette: 150 ms debounce → refetch only while open.
  // No toasts, no runtime calls, no polling replacement: the T83 1.8 s stat
  // poll is still the reconciliation fallback.
  function handleWorkspaceFilesChanged(rawEvent: WorkspaceFilesChangedEvent): void {
    const event = parseWorkspaceFilesChangedEvent(rawEvent);
    if (event === null) return;
    const cur = ref.current;
    const pending = pendingSource.current;
    if (pending && workspacePathMatches(event.workspace, pending.workspace) &&
        matchWorkspaceChange(event, pending.path)) pending.changed = true;
    const targets = workspaceWatchTargets({
      eventWorkspace: event.workspace,
      currentWorkspace: cur.board.workspacePath,
      viewerOpen: cur.view === 'workbench' && cur.fileViewerOpen,
      viewerPath: cur.fileViewerPath,
      filesTabOpen: cur.view === 'workbench' && dockTabOpen(cur.workspaceDock, 'files'),
      quickOpenOpen: cur.quickOpenOpen,
      paletteOpen: cur.paletteOpen,
      event,
    });
    const scheduler = watchSchedulerRef.current;
    if (scheduler === null) return;
    const workspace = cur.board.workspacePath;
    if (targets.viewer !== null) scheduler.viewer(targets.viewer, workspace);
    if (targets.tree) scheduler.surface('tree', workspace);
    if (targets.quickOpen) scheduler.surface('quickOpen', workspace);
    if (targets.palette) scheduler.surface('palette', workspace);
  }

  function mcpAuthActionGuard(message: string): string | null {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      const blocked = 'Settings are read-only right now; try again in a moment.';
      pushToast('error', blocked);
      return blocked;
    }
    if (cur.board.busy) {
      pushToast('error', message);
      return message;
    }
    return null;
  }

  async function handleStartMcpOAuth(server: string): Promise<string | null> {
    const blocked = mcpAuthActionGuard(
      'A turn is running — stop it before signing in to MCP servers.',
    );
    if (blocked !== null) return blocked;
    try {
      const status = await startMcpOAuth(server);
      applyMcpAuthRow(server, status.auth, status.auth_message);
      pushToast('info', `Browser opened for ${server}. Finish signing in there.`);
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not start MCP sign-in: ${message}`);
      return message;
    }
  }

  async function handleSignOutMcp(server: string): Promise<string | null> {
    const blocked = mcpAuthActionGuard(
      'A turn is running — stop it before signing out of MCP servers.',
    );
    if (blocked !== null) return blocked;
    settingsSeqRef.current += 1;
    try {
      const overview = await signOutMcp(server);
      update((s) => ({
        ...s,
        settingsOverview: overview,
        settingsLoading: false,
        settingsError: null,
      }));
      pushToast('success', `Signed out of ${server}.`);
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not sign out of ${server}: ${message}`);
      return message;
    }
  }

  async function handleRetryMcpAuth(server: string): Promise<string | null> {
    const blocked = mcpAuthActionGuard(
      'A turn is running — stop it before reconnecting MCP servers.',
    );
    if (blocked !== null) return blocked;
    try {
      const status = await retryMcpAuth(server);
      applyMcpAuthRow(server, status.auth, status.auth_message);
      if (status.auth === 'pending') {
        pushToast('info', `Browser opened for ${server}. Finish signing in there.`);
      }
      void refreshSettingsOverview();
      return null;
    } catch (reason) {
      const message = describeError(reason);
      pushToast('error', `Could not retry MCP sign-in: ${message}`);
      return message;
    }
  }

  function handleWindowFocus() {
    const cur = ref.current;
    const modalOpenNow =
      !!cur.importing ||
      cur.openCodeImport !== null ||
      cur.secretEditor !== null ||
      cur.fast?.status === 'confirming' ||
      cur.workspaceStats !== null ||
      cur.usageSession !== null ||
      cur.diagnostics !== null ||
      cur.artifactLibrary !== null ||
      cur.workerActivity !== null ||
      cur.sessionJobs !== null ||
      cur.mcpPickerOpen ||
      cur.messageNavSession !== null ||
      currentPermission(cur.board.permissions) !== null ||
      cur.workspaceOpen ||
      cur.modelPickerOpen ||
      cur.moveTarget !== null;
    if (
      cur.phase !== 'ready' ||
      cur.board.busy ||
      resyncInFlightRef.current ||
      modalOpenNow ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (Date.now() - lastResyncAtRef.current < 1500) return;
    void resync();
  }

  // --- Streaming delta coalescer ------------------------------------------
  // Consecutive `text_delta` / `reasoning_delta` events are buffered and folded
  // in at most one state update per visible frame, with no scheduled wakes
  // for a hidden document. Every non-delta event and every
  // explicit action flushes synchronously first, so event ordering and the
  // final `turn_finished` state are exact.
  function applyPendingDeltas(events: readonly DeltaEvent[]) {
    const current = ref.current;
    if (current.phase !== 'ready' || events.length === 0) return;
    // T70: streaming deltas of any background running session must never touch
    // the viewed transcript; fold each into its own cached live view (when one
    // exists) so a mid-turn return still shows the in-flight text. Only the
    // displayed session's deltas update the visible board.
    const visibleEvents: DeltaEvent[] = [];
    for (const event of events) {
      if (event.session_id === current.board.activeSessionId) {
        visibleEvents.push(event);
        continue;
      }
      const cache = hiddenRunningRef.current.get(event.session_id);
      if (cache === undefined) continue;
      hiddenRunningRef.current.set(event.session_id, {
        ...cache,
        board: applyAgentEvent(cache.board, event),
      });
    }
    if (visibleEvents.length === 0) return;
    const nextBoard = applyDeltaBatch(current.board, visibleEvents);
    if (nextBoard !== current.board) {
      update((s) => ({ ...s, board: nextBoard }));
    }
  }

  function getDeltaCoalescer(): DeltaCoalescer {
    if (deltaCoalescerRef.current === null) {
      deltaCoalescerRef.current = new DeltaCoalescer({
        flush: applyPendingDeltas, hidden: streamDocumentHidden(),
      });
    }
    return deltaCoalescerRef.current;
  }

  function flushPendingDeltas(): void {
    deltaCoalescerRef.current?.flushNow();
  }

  // --- T56: background session viewing -------------------------------------
  /**
   * Remember the running session's live view right before another session is
   * displayed. Only the session that is actually running is captured; when
   * the user is already viewing another session the existing cache is kept
   * (live events for the running session continue to update it).
   */
  function captureHiddenRunningView() {
    const cur = ref.current;
    const active = cur.board.activeSessionId;
    if (
      cur.board.busy &&
      !cur.board.cancelling &&
      active !== null &&
      runningSessionIdsOf(cur.board).includes(active)
    ) {
      hiddenRunningRef.current.set(active, {
        sessionId: active,
        workspacePath: cur.board.workspacePath,
        board: cur.board,
      });
    }
  }

  /**
   * Merge the cached live view of a running session into a freshly hydrated
   * board for that session. Applies only when the cache belongs to the opened
   * session and either that session owns the running turn or the workspace is
   * idle (a background finish); opening a third session while another turn
   * runs leaves the cache for the actual running session untouched.
   */
  function mergeHiddenRunningView(
    board: WorkbenchState,
    messages: readonly MessageDto[],
    sessionId: string | null,
    busy: boolean,
    runningSessionId: string | null,
  ): WorkbenchState {
    if (sessionId === null) return board;
    const hidden = hiddenRunningRef.current.get(sessionId);
    if (hidden === undefined) return board;
    if (hidden.workspacePath !== board.workspacePath) {
      // The cache belongs to another workspace's runtime; it can never be
      // reconciled with this board.
      hiddenRunningRef.current.delete(sessionId);
      return board;
    }
    if (busy && runningSessionId !== sessionId) return board;
    hiddenRunningRef.current.delete(sessionId);
    if (hidden.handoffOnly && (!busy || board.activeSession?.id !== sessionId ||
        board.activeSession.parent_id !== null)) return board;
    const merged = hidden.handoffOnly
      ? mergeHandoffTurns(messages, board.turns, hidden.board)
      : mergeLiveTurns(messages, board.turns, hidden.board);
    return {
      ...overlayLiveSessionExtras(board, hidden.board),
      turns: merged.turns,
      streamingTurnId: merged.streamingTurnId,
    };
  }

  /**
   * T64: whether `sessionId` is known to belong to a different workspace than
   * the one currently displayed. The current workspace's session list wins;
   * otherwise the cross-project Home overview (and the hidden live cache for
   * the running session) identify the workspace.
   */
  function sessionIsInAnotherWorkspace(sessionId: string): boolean {
    const cur = ref.current;
    let hidden = hiddenRunningRef.current.get(sessionId) ?? null;
    if (hidden === null) {
      for (const entry of hiddenRunningRef.current.values()) {
        hidden = entry;
        break;
      }
    }
    return sessionWorkspaceDiffersFrom(sessionId, {
      workspacePath: cur.board.workspacePath,
      activeSessionId: cur.board.activeSessionId,
      activeSession: cur.board.activeSession,
      sessionIds: cur.board.sessions.map((session) => session.id),
      overviewSessions: cur.overview?.sessions ?? [],
      hiddenSession:
        hidden === null
          ? null
          : { sessionId: hidden.sessionId, workspacePath: hidden.workspacePath },
    });
  }

  /** Current title for a session id (workspace list, Home overview, cache). */
  function sessionTitleForId(sessionId: string | null): string {
    if (sessionId === null) return 'Untitled';
    const cur = ref.current;
    const cache = hiddenRunningRef.current.get(sessionId);
    let found =
      cur.board.sessions.find((session) => session.id === sessionId) ??
      (cur.board.activeSession?.id === sessionId ? cur.board.activeSession : null) ??
      (cur.overview?.sessions ?? []).find((session) => session.id === sessionId) ??
      (cache?.sessionId === sessionId ? cache.board.activeSession : null) ??
      cache?.board.sessions.find((session) => session.id === sessionId) ??
      null;
    if (found === null) {
      for (const hidden of hiddenRunningRef.current.values()) {
        found =
          hidden.board.sessions.find((session) => session.id === sessionId) ??
          (hidden.board.activeSession?.id === sessionId ? hidden.board.activeSession : null);
        if (found !== null) break;
      }
    }
    return found ? sessionTitle(found) : 'Untitled';
  }

  /**
   * Retire unconfirmed display cards in the finished session, even if a
   * refresh is delayed. Only legacy hosts use the queue for recovery.
   */
  function settlePendingSteers(
    board: WorkbenchState,
    sessionId: string,
  ): { board: WorkbenchState; changed: boolean; dropped: number } {
    if (workerParentId(board, sessionId) !== null) return { board, changed: false, dropped: 0 };
    const pending = board.turns.filter((turn) => turn.steerPending === true);
    if (pending.length === 0) return { board, changed: false, dropped: 0 };
    // Only legacy hosts lack receipts. A current-host card is presentation,
    // never an instruction to replay a prompt whose event might have been lost.
    if (board.steering !== undefined) return {
      board: { ...board, turns: board.turns.filter(turn => turn.steerPending !== true) },
      changed: false, dropped: 0,
    };
    let store = queuesRef.current;
    let dropped = 0;
    const target = board.activeSessionId === sessionId ? displayedQueueTarget(board) : undefined;
    for (const turn of pending) {
      const text = turn.request?.text ?? '';
      if (text.trim().length === 0) continue;
      const result = enqueuePrompt(store, sessionId, text, { now: Date.now(), target });
      if (result.ok) store = result.store;
      else dropped += 1;
    }
    if (store !== queuesRef.current) commitQueues(store);
    return {
      board: { ...board, turns: board.turns.filter((turn) => turn.steerPending !== true) },
      changed: true,
      dropped,
    };
  }

  // --- T43: structured questions ------------------------------------------
  // A UUID cannot change its contents or owner. Never merge a conflicting
  // delivery, transfer answers, or treat such a snapshot as proof of absence.
  function discardConflictingDrafts(items: unknown[], known: readonly PendingQuestion[]) {
    let discarded = false;
    for (const item of items) {
      if (!isPendingQuestionPayload(item)) continue;
      const current = known.find((candidate) => candidate.id === item.id);
      if (current && questionDrafts.get(current) && !sameQuestionRequest(current, item)) {
        questionDrafts.discard(current);
        discarded = true;
      }
    }
    if (discarded) update((s) => ({ ...s }));
  }

  function verifyQuestionQueue(items: unknown, known: readonly PendingQuestion[]) {
    const queue = checkedQuestionQueue(items, known);
    if (!queue && Array.isArray(items)) discardConflictingDrafts(items, known);
    return queue;
  }

  /** A bootstrap snapshot may arrive after a live ask, reply or cancellation. */
  async function refreshPendingQuestions() {
    const ticket = ++questionLoad.current;
    const before = ref.current.questions;
    try {
      const result = await pendingQuestions();
      if (ticket !== questionLoad.current || ref.current.phase !== 'ready') return;
      const current = ref.current.questions;
      const queue = verifyQuestionQueue(result, current.pending);
      if (!queue) return;
      const pending = queue.filter((item) => !questionReplies.retired(item.id));
      // Concurrent activity owns the dock. An older read can fill in a missed
      // entry, but cannot drop a live one, reorder it or overwrite a draft.
      const list = before === current && !current.busyId ? pending
        : [...current.pending, ...pending.filter((item) => !current.pending.includes(item))];
      const next = reconcileQuestions(current, list);
      if (next !== current) {
        update((s) => ({ ...s, questions: next, view: next.pending.length ? 'workbench' : s.view }));
      }
    } catch {
      // Live events still deliver. Only an authoritative result can remove a question.
    }
  }

  /** `question-asked` event: queue it, bring the workbench forward and close
   *  the overlays that would hide the dock (same precedence as a permission
   *  prompt). Terminal/Files/Review/find stay open; the native browser view is
   *  hidden through `browserObscured` while a question is pending. */
  function handleQuestionAsked(payload: PendingQuestion) {
    if (!isPendingQuestionPayload(payload) || questionReplies.retired(payload.id)) return;
    if (ref.current.phase !== 'ready') return;
    flushPendingDeltas();
    // T69: a duplicate `question-asked` event (or one racing the pending-queue
    // reload) must not chime or notify a second time — only a newly queued
    // question does.
    const isNewArrival = isNewQuestionArrival(ref.current.questions, payload.id);
    if (!isNewArrival) {
      discardConflictingDrafts([payload], ref.current.questions.pending);
      return;
    }
    const cur = ref.current;
    const closeWorkspace = cur.workspaceOpen && !cur.workspaceBusy;
    paletteReturnFocusRef.current = null;
    modelPickerReturnFocusRef.current = null;
    update((s) => ({
      ...s,
      questions: upsertPendingQuestion(s.questions, payload),
      workspaceOpen: closeWorkspace ? false : s.workspaceOpen,
      workspaceError: closeWorkspace ? null : s.workspaceError,
      paletteOpen: false,
      modelPickerOpen: false,
      renameOpen: false,
      renameBusy: false,
      renameError: null,
      projectMenuAnchor: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
      sessionMenu: null,
      moveTarget: s.moving ? s.moveTarget : null,
      moveError: s.moving ? s.moveError : null,
      view: 'workbench',
    }));
    // Focused: in-app chime only. Away: the same chime plus a short OS
    // notification (never the question text — see formatNotification).
    notifySessionEvent('questions', {}, payload.session_id);
  }

  /** `question-resolved` event: clear the dock for that id (answered, skipped
   *  or cancelled). The command return value is handled the same way. */
  function handleQuestionResolved(payload: QuestionResolvedEvent) {
    if (!isQuestionResolvedPayload(payload)) return;
    flushPendingDeltas();
    questionReplies.retire(payload.id);
    update((s) => {
      const questions = applyQuestionResolved(s.questions, payload);
      return questions === s.questions ? s : { ...s, questions };
    });
  }

  function currentQuestionForm(pending: PendingQuestion, form: QuestionForm) {
    const cur = ref.current;
    return cur.board.activeSessionId === state.board.activeSessionId && cur.board.workspacePath === state.board.workspacePath &&
      cur.displayedQuestion === pending && questionDrafts.get(pending) === form &&
      cur.questions.busyId === null && !questionObscured(cur);
  }

  /** The component submits for the exact form it rendered, never the next head. */
  async function handleQuestionReply(pending: PendingQuestion, form: QuestionForm, answers?: QuestionAnswerInput[]) {
    if (!currentQuestionForm(pending, form)) return;
    // Hidden running chat caches can change between React commits.
    const { board } = ref.current;
    if (!ownsQuestionForm(form, permissionScope(board, pending.session_id), board)) {
      update((s) => ({ ...s }));
      return;
    }
    const { id } = pending;
    update((s) => ({ ...s, questions: { ...s.questions, busyId: id, error: null } }));
    const result = await questionReplies.submit(pending, async () => {
      const receipt = answers ? await answerQuestion(id, answers) : await skipQuestion(id);
      return isQuestionResolvedPayload(receipt) && receipt.id === id &&
        receipt.status === (answers ? 'answered' : 'skipped');
    }, async () => verifyQuestionQueue(await pendingQuestions(), [pending])?.includes(pending));
    if (result === 'discarded' || ref.current.questions.busyId !== id ||
        !ref.current.questions.pending.includes(pending)) return;
    update((s) => ({
      ...s,
      questions: result === 'retry'
        ? { ...s.questions, busyId: null, error: 'The question is still open. Review your answers and try again.' }
        : applyQuestionResolved(s.questions, pending),
    }));
  }

  /** Clear the inline backend error as soon as the user edits an answer. */
  function clearQuestionError(pending: PendingQuestion) {
    if (ref.current.displayedQuestion !== pending) return;
    update((s) =>
      s.questions.error === null ? s : { ...s, questions: { ...s.questions, error: null } },
    );
  }

  // --- T111: masked write-only secret requests -----------------------------
  /** A contradictory id must never carry a typed value into a different
   * request. Drop the input and wait for an explicit metadata-only check. */
  function noteSecretConflict(item: PendingSecretRequest) {
    const current = ref.current.secretRequests.pending.find((request) => request.id === item.id);
    if (!current || sameSecretRequest(current, item) || secretConflicts.has(current)) return;
    secretConflicts.add(current);
    update((s) => ({ ...s }));
  }

  /** Do not let an earlier snapshot displace a live or newly settled request. */
  async function refreshPendingSecretRequests() {
    const ticket = ++secretLoad.current;
    const before = ref.current.secretRequests;
    try {
      const snapshot = await pendingSecretRequests();
      if (ticket !== secretLoad.current || ref.current.phase !== 'ready') return;
      const current = ref.current.secretRequests;
      const queue = checkedSecretQueue(snapshot, current.pending);
      if (!queue) {
        if (Array.isArray(snapshot)) snapshot.filter(isPendingSecretRequestPayload).forEach(noteSecretConflict);
        return;
      }
      const open = queue.filter((item) => !secretReplies.retired(item.id));
      const list = before === current && !current.busyId ? open
        : [...current.pending, ...open.filter((item) => !current.pending.includes(item))];
      const next = reconcileSecretRequests(current, list);
      if (next !== current) update((s) => ({ ...s, secretRequests: next }));
    } catch {
      // Live events still deliver. A failed read cannot dismiss an input.
    }
  }

  function handleSecretRequested(payload: PendingSecretRequest) {
    if (!isPendingSecretRequestPayload(payload) || secretReplies.retired(payload.id) ||
        ref.current.phase !== 'ready') return;
    flushPendingDeltas();
    if (ref.current.secretRequests.pending.some((item) => item.id === payload.id)) {
      noteSecretConflict(payload);
      return;
    }
    update((s) => ({
      ...s,
      secretRequests: upsertPendingSecretRequest(s.secretRequests, payload),
      paletteOpen: false,
      modelPickerOpen: false,
      renameOpen: false,
      renameBusy: false,
      renameError: null,
      projectMenuAnchor: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
      sessionMenu: null,
      moveTarget: s.moving ? s.moveTarget : null,
      moveError: s.moving ? s.moveError : null,
    }));
  }

  function handleSecretResolved(payload: SecretRequestResolvedEvent) {
    if (!isSecretRequestResolvedPayload(payload)) return;
    flushPendingDeltas();
    const request = ref.current.secretRequests.pending.find((item) => item.id === payload.id);
    const claim = secretClaim.current;
    const choice = claim && claim.request === request && payload.status !== 'cancelled' ? claim.choice : undefined;
    if (request && !matchesSecretReceipt(request, payload, choice)) return;
    secretReplies.retire(payload.id);
    update((s) => {
      const secretRequests = applySecretRequestResolved(s.secretRequests, payload);
      return secretRequests === s.secretRequests ? s : { ...s, secretRequests };
    });
  }

  function ownsSecretReview(review: SecretReview) {
    const cur = ref.current;
    if (cur.secretReview !== review || cur.phase !== 'ready' || cur.secretRequests.pending[0] !== review.request ||
        cur.secretRequests.busyId !== null || cur.setupReconfigure || cur.secretEditor ||
        (review.owner && cur.stoppingSessionIds.includes(review.owner.root))) return false;
    if (sameSecretOwner(review.owner, permissionScope(cur.board, review.request.session_id))) return true;
    update((s) => ({ ...s }));
    return false;
  }

  /** Read metadata only. A failure, different request or malformed snapshot
   * is never a positive receipt, proof of absence or authority to resend. */
  async function checkSecretPending(request: PendingSecretRequest) {
    const queue = checkedSecretQueue(await pendingSecretRequests(), [request]);
    return queue?.includes(request);
  }

  function checkSecretConflict(review: SecretReview) {
    if (!review.conflicted || !ownsSecretReview(review) || secretProbe.current !== undefined) return;
    const { request } = review;
    const finish = (open?: boolean) => {
      if (secretProbe.current !== timer) return;
      clearTimeout(timer);
      secretProbe.current = undefined;
      setCheckingSecret(null);
      if (open === undefined || !ownsSecretReview(review)) return;
      secretConflicts.delete(request);
      update((s) => ({ ...s, secretRequests: open ? s.secretRequests
        : applySecretRequestResolved(s.secretRequests, request) }));
    };
    const timer = setTimeout(() => finish(), 5_000);
    secretProbe.current = timer;
    setCheckingSecret(review);
    void checkSecretPending(request).then(finish, () => finish());
  }

  /** Only the modal owns the value. Dispatch the write once and let the
   * pending-reply controller retain only the request and chosen scope. */
  function handleSecretReply(
    review: SecretReview,
    choice: SecretChoice,
    send: () => Promise<SecretRequestResolvedEvent>,
  ): Promise<SecretSubmitResult> {
    if (!ownsSecretReview(review) || review.conflicted ||
        (choice !== 'skip' && (!review.owner || !isSecretScope(choice)))) return Promise.resolve(false);
    const { request } = review;
    const claim = { request, choice };
    secretClaim.current = claim;
    update((s) => ({ ...s, secretRequests: { ...s.secretRequests, busyId: request.id, error: null } }));
    return secretReplies.submit(request,
      () => send().then((receipt) => matchesSecretReceipt(request, receipt, choice)),
      () => checkSecretPending(request),
    ).then((result) => {
      if (secretClaim.current !== claim || result === 'discarded' ||
          ref.current.secretRequests.pending[0] !== request) return false;
      secretClaim.current = null;
      const accepted = result === 'accepted' || result === 'late';
      update((s) => ({
        ...s,
        secretRequests: result === 'retry'
          ? { ...s.secretRequests, busyId: null, error: choice === 'skip'
            ? 'The request is still open. You can skip it again.'
            : 'The request is still open. Re-enter the value and review the scope before saving.' }
          : applySecretRequestResolved(s.secretRequests, request),
      }));
      return result === 'retry' ? 'reenter' : accepted;
    });
  }

  function cancelSecretTurn(review: SecretReview) {
    if (!ownsSecretReview(review) || review.conflicted || !review.owner) return;
    const { root } = review.owner;
    if (runningSessionIdsOf(ref.current.board).includes(root)) void handleStopSessionTurn(root, true);
  }

  function clearSecretError(review: SecretReview) {
    if (!ownsSecretReview(review)) return;
    update((s) =>
      s.secretRequests.error === null ? s : { ...s, secretRequests: { ...s.secretRequests, error: null } },
    );
  }

  // --- Agent event folding -------------------------------------------------
  function permissionScope(board: WorkbenchState, sessionId: string) {
    const scope = permissionSessionOwner(
      board, hiddenRunningRef.current, runningSessionIdsOf(board), sessionId, board.activeSessionId,
    );
    const first = firstSendRef.current;
    // A racing resync may list a newly created owner before its IPC reply.
    return first && scope && !first.known.has(scope.root) ? null : scope;
  }

  function permissionOwner(board: WorkbenchState, sessionId: string) {
    return permissionScope(board, sessionId)?.root ?? null;
  }

  function requestAccessMode(cur: AppState, request: PermissionRequest, root: string | null): AccessMode {
    if (root === null || manualGoals.current.has(root)) return 'ask';
    const { workspaceAccess: choice, accessModes, board, preferences } = cur;
    if (!choice || accessModes[root] !== undefined) {
      return effectiveAccessMode(accessModes, root, preferences.autoAcceptPermissions);
    }
    // A workspace grant cannot cover idle or manual shell requests, a first
    // send with an unverified owner, or requests received during a transition.
    if (displayTransitionLocked(cur) || cur.shellMode || cur.setupFromComposer || cur.permissionPending ||
        cur.questions.pending.length || cur.secretRequests.pending.length || board.permissions.length ||
        board.cancelling || cur.rewinding || cur.undoing || cur.redoing || cur.worktreeBusy) return 'ask';
    return defaultAccessMode(workspaceRequestFallback(
      choice, board, hiddenRunningRef.current, runningSessionIdsOf(board), request, root, preferences.autoAcceptPermissions,
    ));
  }

  function presentPermission(request: PermissionRequest) {
    const cur = ref.current;
    // Real prompts use a subtle chime while focused and an OS
    // notification only when the app is unfocused/hidden and Permissions
    // notifications are enabled. Bodies never include the full target.
    notifySessionEvent(
      'permissions',
      { toolLabel: permissionActionLabel(request.action) },
      request.session_id,
    );
    // One modal owns focus: close the workspace dialog, back out of an
    // unconfirmed update restart, dismiss the palette / rename dialog / project
    // menu and bring the workbench into view if the user is in Settings.
    const nextUpdate =
      cur.update.phase === 'confirming'
        ? updateReducer(cur.update, { type: 'install-cancelled' })
        : cur.update;
    const closeWorkspace = cur.workspaceOpen && !cur.workspaceBusy;
    paletteReturnFocusRef.current = null;
    modelPickerReturnFocusRef.current = null;
    update((s) => ({
      ...s,
      update: nextUpdate,
      workspaceOpen: closeWorkspace ? false : s.workspaceOpen,
      workspaceError: closeWorkspace ? null : s.workspaceError,
      paletteOpen: false,
      modelPickerOpen: false,
      renameOpen: false,
      renameBusy: false,
      renameError: null,
      projectMenuAnchor: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
      moveTarget: s.moving ? s.moveTarget : null,
      moveError: s.moving ? s.moveError : null,
      view: 'workbench',
    }));
  }

  /** A failed automatic decision must return to manual review, never another
   * automatic attempt. Successful auto-accepts stay entirely silent. */
  async function autoAcceptPermission(request: PermissionRequest, owner: { root: string; workspace: string }) {
    const { id } = request;
    const mount = replyMount.current;
    const current = () => replyMount.current === mount && !permissionReplies.retired(id);
    const show = () => {
      const cur = ref.current;
      const scope = permissionScope(cur.board, request.session_id);
      if (!current() || cur.phase !== 'ready' || cur.workspaceBusy || isUpdateInFlight(cur.update.phase) ||
          scope?.root !== owner.root || scope.workspace !== owner.workspace) return false;
      if (!cur.board.permissions.includes(request)) {
        presentPermission(request);
        update((s) => ({ ...s, board: applyAgentEvent(s.board, { type: 'permission_requested', request }) }));
      }
      return true;
    };
    const sender = new PendingReply<PermissionRequest>(15_000, (progress) => {
      if (!progress || progress.phase === 'sending') return;
      if (progress.phase === 'checking' && !ref.current.board.permissions.includes(request)) return;
      if (show()) setAutomaticProgress((prior) => new Map(prior).set(id, progress));
    });
    automaticReplies.current.set(id, { root: owner.root, sessionId: request.session_id, sender });
    const result = await sender.submit(request,
      () => getAutoAcceptController().accept(request), () => checkPermissionPending(id));
    if (replyMount.current !== mount) return;
    automaticReplies.current.delete(id);
    setAutomaticProgress((prior) => {
      if (!prior.has(id)) return prior;
      const next = new Map(prior);
      next.delete(id);
      return next;
    });
    if (!current() || result === 'discarded') return;
    if (result === 'retry') {
      show();
      return;
    }
    permissionReplies.retire(id);
    if (ref.current.board.permissions.includes(request)) {
      update((s) => ({ ...s, board: dismissPermission(s.board, id) }));
    }
  }

  function handleAgentEvent(event: AgentEvent, delivery: 'live' | 'buffered' = 'live') {
    if (ref.current.phase !== 'ready') return;
    // Observe an exact receipt even after the user has switched away. The
    // ordinary transcript reducer below still owns cards and notifications.
    if (event.type === 'steer_injected' || event.type === 'turn_finished') {
      let reconciledLate = false;
      for (const entry of [...directSteers.pending, ...directSteers.recovery]) {
        if (entry.target.turn.session_id !== event.session_id) continue;
        if (event.type === 'steer_injected') {
          const action = entry.delivery.injected(event.message_id, event.text);
          if (action === 'delivered' && (entry.delivery.ended ||
            (ref.current.board.activeSessionId === event.session_id && !steerChatDisplayed(ref.current.board, entry)))) {
            reconciledLate = true;
          }
          observeDirectSteer(entry, action);
        } else if (!entry.delivery.ended) observeDirectSteer(entry, entry.delivery.finished());
      }
      // A delayed confirmation cannot restart a finished turn or append
      // content after this session has moved to another workspace.
      if (reconciledLate) return;
      const pending = queueSteersRef.current.get(event.session_id);
      if (pending?.delivery) {
        observeQueueSteer(pending, event.type === 'steer_injected'
          ? pending.delivery.injected(event.message_id, event.text) : pending.delivery.finished());
      }
    }
    if (event.type === 'session_handoff' || event.type === 'external_prompt') {
      flushPendingDeltas();
      const current = ref.current.board;
      const now = Date.now();
      const board = applyAgentEvent(current, event, now);
      if (board === current) return;
      // Neither an admitted external prompt nor a reviewed handoff is
      // evidence of ownership of this window's in-flight first send.
      const first = firstSendRef.current;
      if (first && first.workspace === event.workspace_path) {
        (first.handoffs ??= new Set()).add(event.session_id);
      }
      handoffRevision.current += 1;
      const background = hiddenHandoffBoard(board, event, now);
      if (background) {
        hiddenRunningRef.current.set(event.session_id, {
          sessionId: event.session_id, workspacePath: event.workspace_path,
          board: background, handoffOnly: true,
        });
      }
      update((s) => ({ ...s, board, emptySessionIds: s.emptySessionIds.filter((id) => id !== event.session_id) }));
      if (board.sessions !== current.sessions) {
        void refreshProjects(true);
        void refreshHomeOverview(true);
      }
      return;
    }
    const board = ref.current.board;
    if (board.activeSessionId === null && 'session_id' in event && event.session_id &&
        (event.type === 'session_created' || !runningSessionIdsOf(board).includes(event.session_id)) &&
        event.type !== 'session_updated' &&
        !(event.type === 'steer_injected' && board.sessions.some((session) =>
          session.id === event.session_id && session.parent_id === null)) &&
        !(event.type === 'session_created' && event.parent_id !== null)) {
      // While a draft is displayed, a broadcast root creation or an early
      // stream is not proof of ownership. Keep only a bounded pre-reply
      // burst for the matching send. Permissions always go straight to
      // the ownership checks below rather than waiting behind the stream.
      const first = firstSendRef.current;
      if (first && !first.replaced && !first.known.has(event.session_id) &&
          !first.handoffs?.has(event.session_id) && (event.type !== 'session_created' || event.workspace_path === first.workspace)) {
        if (first.early.length < 128) first.early.push(event);
        else first.needsSync = true;
      }
      return;
    }
    if (isDeltaEvent(event)) {
      getDeltaCoalescer().push(event);
      return;
    }
    // Tool lifecycle, step/turn finish, permissions, errors and other control
    // events must observe every delta that arrived before them — in order.
    flushPendingDeltas();
    // T90: a background shell that finished while its chat was idle starts an
    // automatic resume turn on the host (no local send). Its first event is the
    // synthetic completion notice delivered as `steer_injected`; mark that
    // known, non-displayed top-level session as running so the sidebar, Inbox
    // and tabs show Working immediately, and so the normal hidden-finish path
    // (unread mark + toast + background resync) applies when `turn_finished`
    // arrives. See `markHiddenAutoResumeRunning` (subagent children and
    // sessions from another workspace are left untouched).
    if (event.type === 'steer_injected') {
      update((s) => {
        const nextBoard = markHiddenAutoResumeRunning(s.board, event);
        return nextBoard === s.board ? s : { ...s, board: nextBoard };
      });
    }
    const cur = ref.current;
    if (cur.phase !== 'ready') return;

    if (event.type === 'permission_resolved') {
      const { request_id: id, decision } = event;
      if (permissionReplies.retired(id)) return;
      if (decision === 'deny' && cur.sessionJobs?.copyPermission?.id === id) revokeJobCopy();
      if (decision === 'deny' && cur.shellMode && cur.board.permissions.some((request) =>
          request.id === id && request.action === 'shell' && request.session_id === cur.board.activeSessionId)) {
        update((s) => ({ ...s, shellDenial: id }));
      }
      permissionReplies.retire(id);
      automaticReplies.current.get(id)?.sender.clear();
      lastAllowed.current = currentPermission(cur.board.permissions)?.id === id && decision === 'allow'
        ? id : null;
    }
    if (event.type === 'turn_finished') {
      manualGoals.current.delete(event.session_id);
      lastAllowed.current = null;
      for (const [id, reply] of automaticReplies.current) {
        if (event.session_id !== reply.root && event.session_id !== reply.sessionId) continue;
        permissionReplies.retire(id);
        reply.sender.clear();
      }
    }
    if (event.type === 'permission_requested') {
      const request = event.request;
      if (permissionReplies.retired(request.id) || automaticReplies.current.has(request.id) ||
          cur.board.permissions.some((pending) => pending.id === request.id)) return;
      lastAllowed.current = null;
      // The release install owns the host until restart: a late prompt is
      // denied instead of stealing focus from the restart hand-off.
      if (isUpdateInFlight(cur.update.phase)) {
        void replyPermission(request.id, 'deny').catch(() => undefined);
        return;
      }
      // A workspace rebuild is cancelling the old turn; its prompt is stale.
      if (cur.workspaceOpen && cur.workspaceBusy) {
        void replyPermission(request.id, 'deny').catch(() => undefined);
        return;
      }
      // A permission prompt left over from an abandoned session must never
      // open a modal on the new session; deny it so the old turn can wind down.
      // T70: prompts from ANY concurrent running session (displayed or
      // background, any model/workspace) stay answerable, as do their subagent
      // children. Build the allowed set from the displayed session's tree, every
      // running session's tree in the displayed board, and the hidden live
      // caches' boards (which include that workspace's child sessions).
      const runningIds = runningSessionIdsOf(cur.board);
      const allowedPromptSessions = new Set<string>();
      if (cur.board.activeSessionId !== null) {
        for (const id of sessionSubtreeIds(cur.board.sessions, cur.board.activeSessionId)) {
          allowedPromptSessions.add(id);
        }
      }
      for (const runningId of runningIds) {
        for (const id of sessionSubtreeIds(cur.board.sessions, runningId)) {
          allowedPromptSessions.add(id);
        }
        const cache = hiddenRunningRef.current.get(runningId);
        if (cache !== undefined) {
          for (const id of sessionSubtreeIds(cache.board.sessions, runningId)) {
            allowedPromptSessions.add(id);
          }
        }
      }
      // Only a known inactive session is demonstrably abandoned. Unknown
      // ownership (including an unlisted child) always requires a prompt.
      if (
        cur.board.activeSessionId !== null &&
        request.session_id !== cur.board.activeSessionId &&
        !allowedPromptSessions.has(request.session_id) &&
        cur.board.sessions.some((session) => session.id === request.session_id)
      ) {
        void replyPermission(request.id, 'deny').catch(() => undefined);
        return;
      }
      const owner = permissionScope(cur.board, request.session_id);
      // A cross-window revocation may arrive after this event in the WebView.
      if (cur.preferences.autoAcceptPermissions && !storedAutoAccept()) narrowGlobalAccess();
      const requestAccess = requestAccessMode(ref.current, request, owner?.root ?? null);
      if (owner && permissionAutoApproved(requestAccess, request)) {
        // T74: auto-accepted actions are quiet — answer allow-once with no
        // info toast, permission chime or OS notification. The composer's
        // Access badge (Accept edits / Accept all) is the status indicator;
        // only an auto-approval IPC failure toasts (coalesced when several
        // auto-accepts are in flight). Returning here also keeps these
        // requests away from the prompt-only sound/notification code below.
        void autoAcceptPermission(request, owner);
        return;
      }
      presentPermission(request);
    }

    // T70: keep every hidden running session's cached live view up to date.
    // Transcript events of background turns never touch the viewed transcript;
    // session list/title updates are still applied globally below.
    const eventSessionId =
      'session_id' in event && typeof event.session_id === 'string'
        ? event.session_id
        : null;
    if (
      eventSessionId !== null &&
      eventSessionId !== cur.board.activeSessionId &&
      event.type !== 'permission_requested' &&
      event.type !== 'permission_resolved'
    ) {
      const hiddenCache = hiddenRunningRef.current.get(eventSessionId);
      if (hiddenCache !== undefined) {
        hiddenRunningRef.current.set(eventSessionId, {
          ...hiddenCache,
          board: applyAgentEvent(hiddenCache.board, event),
        });
      }
    }

    // T70: did a turn just finish in the background (not in the viewed
    // session)? Captured before the board update removes it from the set.
    const runningIdsAtEvent = runningSessionIdsOf(cur.board);
    const hiddenFinish =
      event.type === 'turn_finished' &&
      runningIdsAtEvent.includes(event.session_id) &&
      event.session_id !== cur.board.activeSessionId;

    // Capture the verified owner before the finish releases its running
    // cache. Late duplicates, foreign workers and idle ids cannot claim it.
    const failure = event.type === 'turn_finished' && isErrorStopReason(event.reason) &&
      runningIdsAtEvent.includes(event.session_id)
      ? tabFailure(cur, event.session_id, permissionScope(cur.board, event.session_id)) : undefined;

    let nextBoard = applyAgentEvent(ref.current.board, event);

    // Do not replay pre-receipt notices into a recording that may have been
    // started later. Only the foreground reducer can accept a live retry.
    if (event.type === 'provider_retry' && delivery === 'live' && cur === ref.current &&
        nextBoard !== cur.board && nextBoard.retryStatus && diagnosticHistory.snapshot().status === 'recording' &&
        windowFocusedRef.current && !streamDocumentHidden() && cur.view === 'workbench' && !cur.shellMode &&
        !cur.selection && !diagnosticsBlocked(cur) && cur.board.activeSessionId === event.session_id &&
        cur.board.activeSession?.id === event.session_id && runningIdsAtEvent.includes(event.session_id) &&
        !cur.pendingDelete?.hiddenIds.includes(event.session_id) && freshRetryMessage(cur.board, event.message_id)) {
      diagnosticHistory.observeRetry(event.status);
    }

    // A modern host verifies unconfirmed steers separately. Only a legacy
    // host still moves its unconfirmed cards into the follow-up queue.
    // Only the turn that owns the displayed board's pending steers may requeue
    // them: a subagent child's turn_finished (or another session's) must not
    // touch the displayed transcript's optimistic steers.
    const finishedOwnsBoard =
      event.type === 'turn_finished' &&
      ((!hiddenFinish && cur.board.activeSessionId === null) ||
        event.session_id === cur.board.activeSessionId);
    if (event.type === 'turn_finished') {
      if (finishedOwnsBoard) {
        const requeued = settlePendingSteers(nextBoard, event.session_id);
        nextBoard = requeued.board;
        if (requeued.changed) {
          pushToast(
            requeued.dropped > 0 ? 'error' : 'info',
            requeued.dropped > 0
              ? 'The turn ended before the steer was applied and the queue is full — the prompt was not kept.'
              : 'The turn ended before the steer was applied — queued as a follow-up.',
          );
        }
      }
      // The hidden view of a background session has its own pending cards.
      if (hiddenFinish) {
        const cache = hiddenRunningRef.current.get(event.session_id);
        if (cache !== undefined) {
          const hiddenRequeued = settlePendingSteers(cache.board, event.session_id);
          if (hiddenRequeued.board !== cache.board) {
            hiddenRunningRef.current.set(event.session_id, {
              ...cache,
              board: hiddenRequeued.board,
            });
          }
          if (hiddenRequeued.changed) {
            pushToast(
              hiddenRequeued.dropped > 0 ? 'error' : 'info',
              hiddenRequeued.dropped > 0
                ? 'The turn ended before the steer was applied and the queue is full — the prompt was not kept.'
                : 'The turn ended before the steer was applied — queued as a follow-up.',
            );
          }
        }
      }
    }

    if (
      event.type === 'tool_call_completed' &&
      event.diff &&
      event.diff.trim().length > 0 &&
      // Ignore stale/child-session events that never reached the visible
      // transcript: only follow a diff that actually belongs to this board.
      turnHasTool(nextBoard.turns, event.call_id)
    ) {
      // Follow the newest completed diff in state so opening the inspector
      // (icon or View diff) always lands on it. The drawer itself is never
      // auto-opened — an inspector the user opened keeps following new diffs.
      nextBoard = selectTool(nextBoard, event.call_id);
    }

    update((s) => ({
      ...s,
      board: nextBoard,
      // T78: a finished (or cancelled) turn is no longer "Stopping…".
      ...(event.type === 'turn_finished'
        ? {
            stoppingSessionIds: withoutStoppingSession(
              s.stoppingSessionIds,
              event.session_id,
            ),
            tabFailures: s.tabFailures.length && runningIdsAtEvent.includes(event.session_id)
              ? s.tabFailures.filter((entry) => entry.sessionId !== event.session_id) : s.tabFailures,
          }
        : null),
    }));

    // Generated titles and approved chat renames also update background
    // chats. Refresh the lists without switching or reloading the transcript.
    if (event.type === 'session_updated') {
      // A title-less update can announce a committed move. Never infer it
      // from the approval itself or replace the current draft or transcript.
      if (event.title == null) movedChats.current.add(event.session_id);
      void refreshProjects(true);
      void refreshHomeOverview(true);
    }

    if (event.type === 'turn_finished') {
      if (event.session_id === cur.board.activeSessionId) {
        // The turn ended while its own session was displayed: there is no
        // hidden view to reconcile when the user returns to it. Other
        // background sessions keep their caches.
        hiddenRunningRef.current.delete(event.session_id);
      }
      // T43/T70: a finished turn cannot have a pending question left. Clear
      // only questions belonging to THIS turn's session tree (board + hidden
      // caches); questions still pending in other concurrent sessions stay in
      // the dock queue.
      if (ref.current.questions.pending.length > 0) {
        const finishedTree = new Set(
          sessionSubtreeIds(cur.board.sessions, event.session_id),
        );
        const cache = hiddenRunningRef.current.get(event.session_id);
        if (cache !== undefined) {
          for (const id of sessionSubtreeIds(cache.board.sessions, event.session_id)) {
            finishedTree.add(id);
          }
        }
        if (
          ref.current.questions.pending.some((question) =>
            finishedTree.has(question.session_id),
          )
        ) {
          update((s) => {
            const pending = s.questions.pending.filter(
              (question) => !finishedTree.has(question.session_id),
            );
            return {
              ...s,
              questions: {
                pending,
                busyId: pending.some((item) => item.id === s.questions.busyId) ? s.questions.busyId : null,
                error: pending.length === 0 ? null : s.questions.error,
              },
            };
          });
        }
      }
      // T111: a finished turn cannot have a pending secret request left. Clear
      // only requests belonging to THIS turn's session tree; requests from
      // other concurrent sessions stay queued in the modal.
      if (ref.current.secretRequests.pending.length > 0) {
        const finishedTree = new Set(
          sessionSubtreeIds(cur.board.sessions, event.session_id),
        );
        const cache = hiddenRunningRef.current.get(event.session_id);
        if (cache !== undefined) {
          for (const id of sessionSubtreeIds(cache.board.sessions, event.session_id)) {
            finishedTree.add(id);
          }
        }
        if (
          ref.current.secretRequests.pending.some((request) =>
            finishedTree.has(request.session_id),
          )
        ) {
          update((s) => {
            const pending = s.secretRequests.pending.filter(
              (request) => !finishedTree.has(request.session_id),
            );
            return {
              ...s,
              secretRequests: {
                pending,
                busyId: pending.some((request) => request.id === s.secretRequests.busyId)
                  ? s.secretRequests.busyId
                  : null,
                error: pending.length === 0 ? null : s.secretRequests.error,
              },
            };
          });
        }
      }
      // T23: decide whether the next queued follow-up may auto-send after this
      // turn. The actual send waits for the follow-up resync to settle the
      // workspace (busy false / session confirmed); a cancelled turn or an
      // explicit Stop leaves the queue untouched for manual resume.
      const finishedSessionId = event.session_id;
      const finishedBucket = queueStorageKey(finishedSessionId);
      // T71: only a first send from the ephemeral draft is "awaiting adoption";
      // a background turn finishing while the new-thread draft is displayed
      // reports `runningSessionId` (and is not this thread's turn).
      const awaitingAdoption =
        cur.board.activeSessionId === null && cur.board.runningSessionId === null;
      const sessionActive =
        cur.board.activeSessionId === finishedSessionId ||
        (awaitingAdoption && cur.board.busy);
      if (event.reason === 'cancelled') {
        heldQueuesRef.current.add(finishedBucket);
      } else {
        const queuedCount =
          queueForSession(queuesRef.current, finishedSessionId).length +
          (awaitingAdoption ? queueForSession(queuesRef.current, null).length : 0);
        const manualStop =
          heldQueuesRef.current.has(finishedBucket) ||
          (awaitingAdoption && heldQueuesRef.current.has(NEW_THREAD_QUEUE_KEY));
        if (
          workerParentId(nextBoard, finishedSessionId) === null &&
          shouldAutoDrainFollowUp({
            reason: event.reason,
            queueCount: queuedCount,
            sessionActive,
            manualStop,
            busy: false,
            cancelling: false,
            resyncing: false,
            permissionPending: false,
          })
        ) {
          pendingDrainRef.current = {
            sessionId: finishedSessionId,
            reason: event.reason,
            attempts: 0,
            awaitingAdoption,
          };
        }
      }
      // T70: a background session's queued follow-up auto-drains without
      // switching the display (send_prompt_to_session), concurrently with any
      // other running turns. Cancelled turns hold the queue for manual resume.
      if (hiddenFinish && event.reason !== 'cancelled') {
        void drainHiddenQueue(event.session_id);
      }
      // Notifications: only for the active session, and cancellation stays
      // silent. Completed turns use Agent; error / max-steps use Errors. T31:
      // a muted session (or one under a muted root) suppresses both the OS
      // notification and the chime — the in-app transcript is unaffected.
      if (event.session_id === cur.board.activeSessionId) {
        if (event.reason === 'completed') {
          notifySessionEvent('agent', { sessionTitle: activeSessionTitle() }, event.session_id);
        } else if (isErrorStopReason(event.reason)) {
          const now = Date.now();
          if (now - lastErrorNotifyAtRef.current > 1500) {
            lastErrorNotifyAtRef.current = now;
            notifySessionEvent('errors', { sessionTitle: activeSessionTitle() }, event.session_id);
          }
        }
        // T31 unread (OpenCode's viewed watermark): a turn that finishes while
        // the user is not looking at the thread (Home/Search/Settings, or the
        // window is hidden) leaves an unread mark; cancelled turns never do.
        // Muted threads keep the mark but hide the dot (showsUnreadIndicator).
        if (
          cur.board.activeSessionId !== null &&
          event.session_id === cur.board.activeSessionId &&
          shouldMarkUnreadOnTurnFinish({
            reason: event.reason,
            view: cur.view,
            documentHidden: typeof document !== 'undefined' && document.hidden,
          })
        ) {
          markUnreadFor(event.session_id, failure);
        }
      } else if (hiddenFinish) {
        // T56: the turn finished in the session that was running in the
        // background. No auto-jump: toast the honest outcome and mark that
        // session unread (an explicit cancel never marks unread) so its
        // sidebar row / tab calls for attention. Opening it clears the mark.
        const notice = backgroundTurnNotice(
          event.reason,
          sessionTitleForId(event.session_id),
        );
        if (notice.unread) markUnreadFor(event.session_id, failure);
        pushToast(notice.kind, notice.text);
      }
      // The bridge drops events on broadcast lag; bootstrap rebuilds the final
      // transcript, sessions and telemetry and clears optimistic streaming.
      if (hiddenFinish) {
        // A partial cache has no display state to restore. Once finished,
        // reopening the receiver should load the authoritative transcript.
        if (hiddenRunningRef.current.get(event.session_id)?.handoffOnly) {
          hiddenRunningRef.current.delete(event.session_id);
        }
        void resyncAfterBackgroundFinish(event.session_id);
      } else {
        const settled = resync(cur.board.streamingTurnId?.startsWith('handoff-'));
        if (finishedOwnsBoard && event.reason === 'completed') {
          // The turn receipt can trail the event by one refresh. Never
          // refresh a new turn, a different display or a queued send here.
          void settled.then(() => {
            const after = ref.current;
            if (!after.board.busy || after.board.activeSessionId !== event.session_id ||
                after.board.streamingTurnId || pendingDrainRef.current) return;
            window.setTimeout(() => {
              const latest = ref.current;
              if (latest.board.busy && !latest.board.streamingTurnId && !pendingDrainRef.current &&
                  latest.board.activeSessionId === event.session_id && latest.composerOwner === after.composerOwner) {
                void resync(true);
              }
            }, 180);
          });
        }
      }
      // T91: a `subtask: true` command's child session finishes just before
      // its result is appended to the parent transcript as a `subtask` tool
      // entry. Refresh once more shortly after a non-active child finish so
      // the entry appears even when the first resync raced the append.
      if (event.session_id !== cur.board.activeSessionId) {
        const known = cur.board.sessions.find((session) => session.id === event.session_id);
        if (known === undefined || known.parent_id !== null) {
          window.setTimeout(() => {
            if (ref.current.phase === 'ready') void resync();
          }, 350);
        }
      }
    }

    // Fatal error events can arrive without a follow-up turn_finished; notify
    // Errors once (de-duplicated against an error stop reason arriving next).
    if (
      event.type === 'error' &&
      event.fatal &&
      (event.session_id === null || event.session_id === cur.board.activeSessionId)
    ) {
      const now = Date.now();
      if (now - lastErrorNotifyAtRef.current > 1500) {
        lastErrorNotifyAtRef.current = now;
        const sessionId = event.session_id ?? cur.board.activeSessionId;
        notifySessionEvent('errors', { sessionTitle: activeSessionTitle() }, sessionId);
      }
    }
  }

  // --- Startup / setup view ------------------------------------------------
  async function loadInitial() {
    try {
      const snapshot = await bootstrap();
      lastResyncAtRef.current = Date.now();
      const restoredDraft = draftForSession(snapshot.session?.id ?? null);
      update((s) => ({
        ...s,
        board: stateFromSnapshot(snapshot, undefined, { fresh: true }),
        draft: restoredDraft,
        historyCursor: null,
        historyDraft: '',
        startupError: '',
        phase: 'ready',
        // T71: bootstrap with no active session is already an ephemeral
        // new-thread draft; pin its model baseline and fetch legacy empties.
        newThreadBaselineModelId: snapshot.session === null ? snapshot.base_model_id ?? snapshot.model_id : null,
        emptySessionIds: [],
        focusSignal: s.focusSignal + 1,
      }));
      void refreshProjects(true);
      void refreshHomeOverview(true);
      // T43: a question may have been asked while the webview was reloading;
      // the turn is still blocked in Rust, so recover it from the host.
      void refreshPendingQuestions();
      // T111: same for a masked secret request (and its queue).
      void refreshPendingSecretRequests();
    } catch (reason) {
      update((s) => ({
        ...s,
        startupError: describeError(reason),
        phase: 'setup',
      }));
    }
  }

  // Guided onboarding succeeded: `complete_setup` saved auth/config and
  // returned the ready snapshot, so switch straight to the workbench without a
  // restart (the agent-event listener registered at mount keeps running).
  function handleSetupReady(snapshot: WorkspaceSnapshot) {
    if (state.setupDestination && ref.current.setupDestination !== state.setupDestination) {
      void resync(true);
      return;
    }
    const reconfigured = ref.current.setupReconfigure;
    lastResyncAtRef.current = Date.now();
    lastTurnCountRef.current = 0;
    lastSessionKeyRef.current = null;
    // Reconfiguring setup keeps the composer draft when the same session stays
    // active; a first-run setup restores whatever draft is saved for its session.
    const board = stateFromSnapshot(snapshot, undefined, { fresh: true });
    const sameSession = sameSetupDraft(ref.current, board);
    const nextDraft = sameSession
      ? ref.current.draft
      : board.activeSessionId === null
        ? draftAt(draftBookRef.current, board.workspacePath)?.text ?? ''
        : reconfigured && board.activeSessionId === ref.current.board.activeSessionId
          ? ''
          : draftForSession(board.activeSessionId);
    update((s) => ({
      ...s,
      board,
      draft: nextDraft,
      pendingAttachments: sameSession ? s.pendingAttachments : [],
      quotes: sameSession ? s.quotes : [],
      historyCursor: sameSession ? s.historyCursor : null,
      historyDraft: sameSession ? s.historyDraft : '',
      startupError: '',
      phase: 'ready',
      setupReconfigure: false,
      view: 'workbench',
      workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
      newThreadBaselineModelId: snapshot.session === null ? snapshot.base_model_id ?? snapshot.model_id : null,
      emptySessionIds: [],
      followLatest: true,
      showJump: false,
      composerMenu: null,
      focusSignal: s.focusSignal + 1,
    }));
    void refreshProjects(true);
    void refreshHomeOverview(true);
    void refreshPendingQuestions();
    pushToast(
      'success',
      reconfigured ? 'Setup saved — your new model is active.' : "You're all set — start a thread.",
    );
  }

  // --- Commands ------------------------------------------------------------
  function canRestoreDraft(s: AppState, failed: RejectedDraft) {
    return ownsRejectedDraft(s, failed) && composerEmpty(s) && !s.board.busy &&
      s.view === 'workbench' && !s.shellMode && !settingsActionLocked(s) &&
      !s.fast && workerParentId(s.board) === null &&
      (failed.activeSessionId === null || (s.board.activeSession?.id === failed.activeSessionId &&
        !s.pendingDelete?.hiddenIds.includes(failed.activeSessionId)));
  }

  function restoreDraft(s: AppState, failed: RejectedDraft): AppState {
    return {
      ...s, draft: failed.draft, pendingAttachments: failed.pendingAttachments, quotes: failed.quotes,
      fast: null, historyCursor: null, historyDraft: '', focusSignal: s.focusSignal + 1,
      rejected: s.rejected === failed ? null : s.rejected,
    };
  }

  function resolveRejectedDraft(failed: RejectedDraft, restore: boolean) {
    const cur = ref.current;
    if (cur.rejected !== failed || !ownsRejectedDraft(cur, failed)) return;
    if (!restore) {
      update((s) => ({ ...s, rejected: null }));
      return;
    }
    if (sendInFlightRef.current || !canRestoreDraft(cur, failed)) return;
    persistDraftForSession(failed.activeSessionId, failed.draft);
    update((s) => restoreDraft(s, failed));
  }

  function rejectSubmission(
    failed: RejectedDraft, clearedRevision: number, turnId: string | null, reason: unknown,
  ) {
    const cur = ref.current;
    const id = failed.activeSessionId;
    const recording = failed.pendingAttachments.some(isPendingRecording);
    const error = recording
      ? 'Could not send this message. Check the recording format and model, then try again.'
      : failed.pendingAttachments.some(isPendingContext)
        ? 'Could not send this message. Review the attachments and try again.'
        : describeError(reason);
    const here = ownsRejectedDraft(cur, failed);
    const original = here && cur.composerOwner === failed.composerOwner;
    if (id === null && failed.workspacePath !== cur.board.workspacePath && failed.draft &&
        failed.draft.length <= MAX_DRAFT_LENGTH && !draftAt(draftBookRef.current, failed.workspacePath)?.text) {
      // Do not persist attachments, composed quotes or expanded commands.
      rememberDraft({ text: failed.draft }, failed.workspacePath);
      pushToast('error', 'An unsent message was restored in its original project.');
      return;
    }
    const cached = id && hiddenRunningRef.current.get(id);
    if (id && cached && cached.workspacePath === failed.workspacePath &&
        turnId && cached.board.streamingTurnId === turnId) {
      hiddenRunningRef.current.delete(id);
    }
    let next = cur;
    if (original) {
      const board = turnId && cur.board.streamingTurnId === turnId
        ? rollbackOptimisticTurn(cur.board, turnId) : cur.board;
      // The immediate resync can replace board alerts before they paint.
      // Keep the safe recording error in the window's toast list instead.
      next = { ...cur, board: recording ? board : commandFailed(board, error) };
    }
    // Never fill isolated fields. Any intervening change (even a canceled
    // read or a draft edited back to empty) requires an explicit restore.
    const restore = original && cur.composerRevision === clearedRevision && canRestoreDraft(next, failed);
    if (restore) {
      persistDraftForSession(id, failed.draft);
      next = restoreDraft(next, failed);
    } else if ((id !== null || here) && keepRejectedDraft(failed) &&
        (!id || (!cur.pendingDelete?.hiddenIds.includes(id) && workerParentId(cur.board, id) === null))) {
      next = { ...next, rejected: failed };
    }
    update(() => next);
    if (!here) {
      pushToast('error', next.rejected === failed
        ? 'A message failed in another chat. Return there to restore it.'
        : 'A message failed in another chat and could not be restored.');
    } else if (!restore && next.rejected !== failed) {
      pushToast('error', 'The earlier message could not be recovered. Your current draft is unchanged.');
    } else if (original && (!turnId || recording)) {
      pushToast('error', error);
    }
    if (next.rejected === failed && cur.rejected) {
      pushToast('warning', 'Only the latest unsent message is kept in this window.');
    }
    if (original && turnId && !cur.pendingSessionId && !cur.workspaceBusy) void resync();
  }

  function draftMedia(s: AppState, files: ReturnType<typeof stagedMedia>) {
    const match = matchCustomCommandDraft(s.draft, s.composerMenu?.commands ?? []);
    const overrides = match ? commandOverridesForMatch(match) : null;
    const review = reviewMedia(s.board, files, overrides);
    // Local composer actions consume no attachments. A custom command with
    // the same spelling takes precedence and does require validation.
    if (isPrivateCommand(s.draft)) return { ...review, blocked: null };
    if (!match && (directoryArgument(s.draft) !== undefined || desktopAction(s.draft))) {
      return { ...review, blocked: null };
    }
    return review;
  }

  async function handleSend(source?: DirectSubmit) {
    flushPendingDeltas();
    const cur = ref.current;
    if (editingQuoteComment(cur.quotes) || cur.attachmentRead || cur.selection || cur.switchingEffort) return;
    if (workerParentId(cur.board) !== null || cur.fast?.status === 'confirming' || consumeDesktopAction(cur, source !== 'queue-fallback')) return;
    const speed = source !== 'queue-fallback' && !cur.draft.trimStart().startsWith('/') ? cur.fast : null;
    if (!speed) clearFast();
    if (consumeDirectoryCommand(cur)) return;
    if (consumeSetupCommand(cur)) return;
    if (
      cur.phase !== 'ready' ||
      cur.board.busy ||
      cur.enablingEditing ||
      cur.resyncing ||
      cur.pendingSessionId !== null ||
      currentPermission(cur.board.permissions) !== null ||
      // T46: quotes alone are not sendable — text or attachments are still
      // required (the same pure rule drives Composer's Send/Enter and canSend).
      !hasSendablePrompt(cur.draft, cur.pendingAttachments.length)
    ) {
      return;
    }
    // Validate before an MCP prompt can run, preserving text, media, quotes
    // and the selected model when the current request cannot be accepted.
    const files = stagedMedia(cur.pendingAttachments);
    const initial = draftMedia(cur, files);
    if (initial.blocked) {
      pushToast('error', initial.blocked);
      return;
    }
    // T63: `board.busy` only flips when the optimistic turn is committed below;
    // this synchronous guard closes the async gap (MCP prompt expansion + the
    // optimistic update) so a double-click or repeated Enter cannot start two
    // sends — and therefore cannot upload the same image twice.
    if (sendInFlightRef.current) return;
    sendInFlightRef.current = true;
    // T57: resolve a leading MCP prompt command (`/server:prompt args…`) to
    // the rendered `prompts/get` text before anything is cleared or sent; a
    // validation/transport error keeps the draft untouched and toasts.
    const expanded = await expandCommandDraft(cur.draft);
    const inputs = attachmentInputs(cur.pendingAttachments);
    const proofs = files.recordings?.length ? await recordingProofs(inputs) : undefined;
    // A prompt expansion can await an MCP server. Never send its result
    // or the original files into a newly selected chat or over a newer edit.
    const current = ref.current;
    // Never silently retarget or downgrade a previously confirmed send. In
    // particular, no command expansion or override can inherit Fast mode.
    if (speed && (expanded !== null || current.fast !== speed || current.resyncing ||
        fastUnavailable(current) || !sameFastTarget(speed.target, fastTarget(current.board)))) {
      sendInFlightRef.current = false;
      clearFast();
      pushToast('info', 'The Fast mode target changed. Nothing was sent.');
      return;
    }
    if (!validSubmission(cur) || current.board.busy) {
      sendInFlightRef.current = false;
      pushToast('info', 'The conversation or draft changed. Nothing was sent.');
      return;
    }
    if (expanded !== null && 'busy' in expanded) {
      sendInFlightRef.current = false;
      return;
    }
    if (expanded !== null && 'error' in expanded) {
      pushToast('error', expanded.error);
      sendInFlightRef.current = false;
      return;
    }
    // T46: compose the quoted context once, at the send boundary. The raw
    // draft (persisted by drafts, restored on failure) stays the user's words;
    // the composed text is what the optimistic bubble, `send_prompt`, prompt
    // history and the persisted transcript carry. With no quote cards,
    // `composePromptWithQuotes` returns the prompt unchanged — the historical
    // payload is preserved exactly. For MCP prompts the expanded text is the
    // prompt and the raw command draft is what a failed send restores (T57).
    const rawDraft = cur.draft;
    const rawPrompt = attachmentPrompt(rawDraft, cur.pendingAttachments, expanded?.text);
    const prompt = composePromptWithQuotes(rawPrompt, cur.quotes);
    // T34: snapshot the staged attachments for this send. They are cleared
    // optimistically below (like the draft) and restored if `send_prompt`
    // rejects; the host re-validates every image regardless.
    const attachments = cur.pendingAttachments;
    // A different tab can be active by the time the native send resolves.
    const startingSessionId = cur.board.activeSessionId;
    const submitted = rejectedDraft(cur);
    // T91: per-invocation overrides from the typed custom command's
    // frontmatter (`null` for every other draft, keeping old payloads intact).
    const overrides = expanded?.overrides ?? null;
    const finalMedia = reviewMedia(current.board, files, overrides);
    if (files.recordings?.length && !finalMedia.blocked &&
        (!initial.recordingRoute || initial.recordingRoute !== finalMedia.recordingRoute ||
         finalMedia.warning !== initial.warning)) {
      pushToast('error', 'The recording destination changed. Review the model before sending again.');
      sendInFlightRef.current = false;
      return;
    }
    if (finalMedia.blocked || (finalMedia.warning && !initial.warning)) {
      pushToast('error', finalMedia.blocked ?? 'PDF processing changed. Review any fees before sending again.');
      sendInFlightRef.current = false;
      return;
    }
    // A direct send supersedes any pending auto-drain for this thread; the
    // queue itself stays untouched and (after a successful natural turn) its
    // head auto-sends next. Held-queue flags are cleared on success below.
    if (
      pendingDrainRef.current !== null &&
      (queueStorageKey(pendingDrainRef.current.sessionId) ===
        queueStorageKey(cur.board.activeSessionId) ||
        (cur.board.activeSessionId === null && pendingDrainRef.current.awaitingAdoption))
    ) {
      pendingDrainRef.current = null;
      clearDrainTimer();
    }
    // T70: a new turn supersedes the older hidden cache for THIS session only;
    // other background sessions keep their live caches.
    if (cur.board.activeSessionId !== null) {
      hiddenRunningRef.current.delete(cur.board.activeSessionId);
    }
    // T91: `subtask: true` starts a real child task instead of a main turn.
    // There is no optimistic main bubble; the parent stays idle and resyncs
    // when the child finishes so the `subtask` tool entry appears. A rejected
    // send restores the raw draft and shows a clean error (nothing is sent).
    if (overrides?.subtask === true) {
      persistDraftForSession(cur.board.activeSessionId, '');
      update((s) => ({
        ...s,
        draft: '',
        quotes: [],
        historyCursor: null,
        historyDraft: '',
        focusSignal: s.focusSignal + 1,
      }));
      const clearedRevision = ref.current.composerRevision;
      try {
        const result = await sendDisplayed(cur.board, prompt, undefined, overrides);
        const nextHistory = recordPrompt(promptHistoryRef.current, prompt);
        promptHistoryRef.current = nextHistory;
        savePromptHistory(nextHistory);
        heldQueuesRef.current.delete(queueStorageKey(startingSessionId));
        if (!result.stopped) afterSessionAdopted(result.session_id, result.migrated);
        lastResyncAtRef.current = Date.now();
        pushToast(
          'info',
          'Subtask started — its result will appear in this chat when it finishes.',
        );
        void resync();
      } catch (reason) {
        rejectSubmission(submitted, clearedRevision, null, reason);
      } finally {
        sendInFlightRef.current = false;
      }
      return;
    }
    // Sending clears the current session's saved draft immediately (the host
    // now owns the prompt). History is only recorded after a successful send.
    persistDraftForSession(cur.board.activeSessionId, '');
    const optimistic = beginOptimisticTurn(
      cur.board,
      prompt,
      Date.now(),
      inputs,
      proofs,
    );
    const turnId = optimistic.turns[optimistic.turns.length - 1]?.id ?? null;
    update((s) => ({
      ...s,
      board: optimistic,
      sendingTurnId: turnId,
      fast: null,
      draft: '',
      pendingAttachments: [],
      quotes: [],
      historyCursor: null,
      historyDraft: '',
      ...followAfterSubmit(s, source === 'in-place', optimistic),
      focusSignal: s.focusSignal + 1,
    }));
    const clearedRevision = ref.current.composerRevision;
    try {
      // Image-only sends pass an empty prompt plus attachments; text-only
      // sends keep the exact historical `sendPrompt(prompt)` payload.
      const result = await sendDisplayed(
        cur.board, prompt, attachments.length > 0 ? inputs : undefined, overrides, speed?.target,
      );
      // Remember real prompts (trimmed, newest first, consecutive duplicates
      // collapsed). Slash commands never reach handleSend.
      const nextHistory = recordPrompt(promptHistoryRef.current, prompt);
      promptHistoryRef.current = nextHistory;
      savePromptHistory(nextHistory);
      if (!result.stopped) {
        heldQueuesRef.current.delete(queueStorageKey(startingSessionId));
        afterSessionAdopted(result.session_id, result.migrated);
      }
      lastResyncAtRef.current = Date.now();
    } catch (reason) {
      rejectSubmission(submitted, clearedRevision, turnId, reason);
    } finally {
      // T63: the host has accepted or rejected the payload (or the turn ended
      // first). Clear the in-flight guard and the `Sending image…` status; the
      // turn card then shows the normal provider wait or the restored draft.
      sendInFlightRef.current = false;
      update((s) => (s.sendingTurnId === null ? s : { ...s, sendingTurnId: null }));
    }
  }

  function shellTarget(cur: AppState): ShellTarget | null {
    if (cur.view !== 'workbench' || navigationLocked(cur) || cur.shellMode ||
      cur.questions.pending.length || cur.secretRequests.pending.length) return null;
    return foregroundShells(cur.board);
  }

  const backgroundRequest = useRef<ShellTarget | null>(null);
  async function moveShellsToBackground(target: ShellTarget | null) {
    if (!target || !sameShellTarget(target, shellTarget(ref.current)) ||
      sameShellTarget(target, backgroundRequest.current)) return;
    backgroundRequest.current = target;
    const { sessionId, workspace, messageId, callIds } = target;
    const visible = () => ref.current.board.activeSessionId === sessionId &&
      ref.current.board.workspacePath === workspace;
    try {
      const count = await backgroundSessionShells(sessionId, workspace, messageId, callIds);
      if (visible()) pushToast(count ? 'info' : 'warning', count === 0 ? 'No command moved. It may have finished, or all background slots are in use.'
        : count === 1 ? 'Command moved to the background.' : `Moved ${count} commands to the background.`);
    } catch (error) {
      if (visible()) pushToast('error', describeError(error));
    } finally {
      if (backgroundRequest.current === target) backgroundRequest.current = null;
    }
  }

  function releasePendingStop(ticket: PendingStop, session: string | null) {
    const board = ref.current.board;
    if (!ticket.visible(board, session) || !board.cancelling) return;
    update((s) => ({ ...s, board: setCancelling(s.board, false) }));
    pushToast('warning', 'Could not confirm Stop. Try again if the chat is still running.');
  }

  async function stopAccepted(ticket: PendingStop, id: string, turn: string) {
    // A lost completion event or IPC reply must not permanently disable
    // the composer. Refresh once, and never resend Stop on a timer.
    const timer = window.setTimeout(() => {
      stopConfirmations.current.delete(timer);
      if (ticket.visible(ref.current.board, id) && ref.current.board.cancelling) {
        releasePendingStop(ticket, id);
        void resync();
      }
    }, 5_000);
    stopConfirmations.current.add(timer);
    try {
      if (await cancelReceivedTurn(id, turn)) return;
      if (!stopConfirmations.current.delete(timer)) return;
      window.clearTimeout(timer);
      // It may already have finished. A second Stop could hit its successor.
      const board = ref.current.board;
      if (!ticket.visible(board, id) || !board.cancelling) return;
      update((s) => ({ ...s, board: setCancelling(s.board, false) }));
      void resync();
    } catch {
      if (!stopConfirmations.current.delete(timer)) return;
      window.clearTimeout(timer);
      releasePendingStop(ticket, id);
    }
  }

  async function handleCancel() {
    flushPendingDeltas();
    const cur = ref.current;
    if (cur.phase !== 'ready' || !cur.board.busy || cur.board.cancelling) return;
    // T56: Stop/Esc/Ctrl+G only stop the turn the user is looking at. While
    // another session is displayed the composer offers no Stop and Esc must
    // not silently cancel the background turn (use Go to running session).
    const running = runningSessionIdFor(cur.board);
    const ticket = pendingStop.current;
    const waiting = ticket?.visible(cur.board) && !firstSendRef.current?.replaced;
    if (!waiting && (running === null || running !== cur.board.activeSessionId)) return;
    // T23: an explicit Stop (composer Stop, Esc, Ctrl+G) suspends auto-drain
    // for this session's queue. Queued prompts stay in the strip so the user
    // can Send next / Alt+Enter to resume, or remove/clear them.
    heldQueuesRef.current.add(queueStorageKey(cur.board.activeSessionId));
    pendingDrainRef.current = null;
    clearDrainTimer();
    update((s) => ({ ...s, board: setCancelling(s.board, true) }));
    if (ticket && waiting) {
      ticket.hold(() => releasePendingStop(ticket, ticket.session));
      return;
    }
    const stillHere = () => ref.current.board.activeSessionId === running &&
      ref.current.board.workspacePath === cur.board.workspacePath &&
      ref.current.board.streamingTurnId === cur.board.streamingTurnId && ref.current.board.cancelling;
    try {
      const signalled = await cancelTurn(running ?? undefined);
      if (!signalled && stillHere()) {
        let next = setCancelling(ref.current.board, false);
        next = pushAlert(
          next,
          'info',
          'The turn had already finished; the workbench is being refreshed.',
        );
        update((s) => ({ ...s, board: next }));
        void resync();
      }
    } catch (reason) {
      if (!stillHere()) return;
      let next = setCancelling(ref.current.board, false);
      next = commandFailed(next, `Could not stop the turn: ${describeError(reason)}`);
      update((s) => ({ ...s, board: next }));
    }
  }

  /**
   * T78: Stop one specific session's running turn (background or displayed)
   * from a session row, tab strip or Inbox menu. Targets the session id
   * directly via `stop_session_turn`: the display never switches and other
   * concurrent turns keep running. The session is optimistically marked
   * "Stopping…" and the marker clears when `turn_finished`/resync removes it
   * from the running set (or immediately if the host says the turn already
   * finished / the call fails). For the displayed session this mirrors the
   * composer Stop: the queue auto-drain is held and the cancelling state shows.
   */
  async function handleStopSessionTurn(sessionId: string, privateRequest = false) {
    flushPendingDeltas();
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) return;
    const running = runningSessionIdsOf(cur.board);
    if (!running.includes(sessionId)) {
      // Lost the race with a finish (or a stale menu): refresh quietly.
      update((s) => ({ ...s, board: pushAlert(s.board, 'info', STOP_ALREADY_FINISHED_ALERT) }));
      void resync();
      return;
    }
    if (cur.stoppingSessionIds.includes(sessionId)) return;
    const displayed = sessionId === cur.board.activeSessionId;
    if (displayed && pendingStop.current?.visible(cur.board)) {
      await handleCancel();
      return;
    }
    if (displayed) {
      // Same explicit-Stop queue hold as handleCancel/composer Stop: queued
      // follow-ups stay in the strip for manual resume instead of auto-draining.
      heldQueuesRef.current.add(queueStorageKey(sessionId));
      pendingDrainRef.current = null;
      clearDrainTimer();
    }
    update((s) => ({
      ...s,
      stoppingSessionIds: withStoppingSession(s.stoppingSessionIds, sessionId),
      ...(displayed && s.board.busy ? { board: setCancelling(s.board, true) } : null),
    }));
    try {
      await stopSessionTurn(sessionId);
      // Success: the running indicator/Stopping… marker clears when the
      // `turn_finished` event (and its resync) reports this session idle.
    } catch (reason) {
      const message = describeError(reason);
      if (isStopAlreadyFinished(message)) {
        update((s) => ({
          ...s,
          board: pushAlert(
            sessionId === s.board.activeSessionId ? setCancelling(s.board, false) : s.board,
            'info',
            STOP_ALREADY_FINISHED_ALERT,
          ),
          stoppingSessionIds: withoutStoppingSession(s.stoppingSessionIds, sessionId),
        }));
        void resync();
        return;
      }
      update((s) => ({
        ...s,
        board: privateRequest
          ? commandFailed(sessionId === s.board.activeSessionId ? setCancelling(s.board, false) : s.board,
            'Could not stop the requesting chat.')
          : commandFailed(s.board, stopTurnFailureMessage(message)),
        stoppingSessionIds: withoutStoppingSession(s.stoppingSessionIds, sessionId),
      }));
    }
  }

  function presetDisabledReason(cur: AppState, preset: ModelPreset) {
    const stale = incompatiblePreset(preset, cur.board.models, cur.preferences.hiddenModels);
    if (stale) return stale;
    if (workerParentId(cur.board) !== null) return 'Worker transcripts are view-only';
    return pickerBlocked(cur);
  }

  function currentPreset(cur: AppState) {
    const model = cur.board.models.find((m) => m.id === cur.board.modelId);
    if (!model) return null;
    const profile = {
      modelId: model.id,
      provider: model.provider,
      effort: cur.board.reasoningEffort ?? null,
    };
    return incompatiblePreset(profile, cur.board.models, cur.preferences.hiddenModels) ? null : profile;
  }

  function saveModelPreset(slot: ModelSlot) {
    const cur = ref.current;
    const profile = currentPreset(cur);
    if (!profile || workerParentId(cur.board) !== null || !cur.modelPickerOpen) return;
    // The star is a browsing convenience. Neither reordering nor unstarring
    // favourites can change the meaning of a numbered keyboard shortcut.
    const favourites = cur.preferences.favouriteModels;
    updatePreferences({
      modelPresets: changePreset(cur.preferences.modelPresets, slot, profile),
      favouriteModels: favourites.includes(profile.modelId) ? favourites : [...favourites, profile.modelId],
    });
  }

  function applyModelPreset(slot: ModelSlot) {
    const cur = ref.current;
    if (state.selectionRevision !== cur.selectionRevision) return;
    const preset = cur.preferences.modelPresets.find((row) => row.slot === slot);
    if (!preset) return;
    const blocked = presetDisabledReason(cur, preset);
    if (blocked) {
      pushToast('info', blocked);
      return;
    }
    if (cur.modelPickerOpen) closeModelPicker(true);
    void changeSelection({ kind: 'model', model: preset.modelId, preset }, cur.selectionRevision);
  }

  /** A synchronous refusal lets the composer keep an unaccepted @mention. */
  function changeSelection(
    request: SelectionRequest, revision: number, slash?: AppState, search?: PickerSearch,
    setup?: { reviewId: string; apiKey?: string },
  ): boolean {
    flushPendingDeltas();
    const cur = ref.current;
    if (cur.selectionRevision !== revision || pickerBlocked(cur) || cur.modelPickerOpen ||
        (setup && (request.kind !== 'model' || providerSetupBusy(cur) || !samePickerDraft(state, cur))) ||
        sendInFlightRef.current || mcpPromptBusyRef.current ||
        drainingRef.current === queueStorageKey(cur.board.activeSessionId)) return false;
    const { target, mode } = effortOwner(cur.board);
    const selection = { request, target, mode, restoring: false, baseModel: baseModel(cur.board) };
    if (!ownsSelection(cur.board, selection)) return false;
    update((s) => ({ ...s, selection }));
    if (ref.current.selection !== selection) return false;
    void finishSelection(selection, slash, search, setup && completeModelSetup(setup.reviewId, setup.apiKey));
    return true;
  }

  async function finishSelection(
    selection: ModelSelection, slash?: AppState, search?: PickerSearch, setup?: Promise<WorkspaceSnapshot>,
  ): Promise<void> {
    const { request, target } = selection;
    try {
      let snapshot: WorkspaceSnapshot;
      switch (request.kind) {
        case 'restore':
          snapshot = await restoreNewThreadSelection(target, request.selection);
          break;
        case 'agent':
          snapshot = await setAgent(request.agent, target);
          break;
        case 'model':
          snapshot = setup ? await setup : await setModel(request.model, request.preset && {
            workspace: target.workspace,
            session_id: target.session_id,
            provider: request.preset.provider,
            effort: request.preset.effort ?? 'default',
          }, target);
          break;
      }
      const current = ref.current;
      if (current.selection !== selection) return;
      // Once committed, reconcile a successful change even if the user has
      // continued typing. applySelection only replaces model-owned fields.
      if (setup && (!samePickerOwner(state, current) || request.kind !== 'model' ||
          current.preferences.hiddenModels.includes(request.model) ||
          snapshot.session?.created_at !== current.board.activeSession?.created_at ||
          snapshot.models.filter((row) => row.id === request.model).length !== 1)) {
        throw new Error('Stale model setup');
      }
      const board = applySelection(current.board, selection, snapshot);
      if (setup && board === current.board) throw new Error('Stale model setup');
      const draftEffort = board === current.board ? current.draftEffort
        : request.kind === 'restore' ? request.selection.effort
        : request.kind === 'model' && request.preset ? request.preset.effort ?? 'default' : undefined;
      if (slash && board !== current.board && sameSubmission(slash, current)) handleDraftChange('');
      update((s) => ({ ...s, board, selection: null, draftEffort }));
      if (board === current.board || request.kind === 'restore') return;
      if (request.kind === 'agent') {
        pushToast('success', `Agent: ${agentDisplayName(board.agent)}.`);
      } else {
        const preset = request.preset;
        // Only a confirmed manual change counts. Agent routing, draft
        // restoration, and presets changing only the effort stay out.
        const provider = request.provider ?? preset?.provider;
        const selected = board.models.find((model) => model.id === board.modelId);
        if (provider && board.modelId !== current.board.modelId && board.modelId === request.model &&
            !current.preferences.hiddenModels.includes(board.modelId) &&
            selected?.provider === provider) {
          setRecentModels(recordRecentModel({ id: board.modelId, provider }));
        }
        dismissModelNotice();
        const label = selected ? modelName(selected, 'route') : modelDisplayName(board.modelId);
        pushToast('success', preset ? `Preset ${preset.slot} · ${presetLabel(preset)}`
          : `Model switched to ${label}.`, { modelSwitch: true });
      }
    } catch (reason) {
      if (ref.current.selection !== selection) return;
      update((s) => ({
        ...s, selection: null,
        modelPickerRestore: search && samePickerDraft(state, s) && !s.modelPickerOpen ? search : undefined,
      }));
      if (setup) {
        pushToast('error', 'Could not confirm the model change. Reopen Models and check providers again.',
          { modelSwitch: true });
      } else if (request.kind === 'restore') {
        pushToast('warning', 'The saved draft settings are unavailable. Check the model and agent before sending.');
      } else {
        const item = request.kind === 'agent' ? 'agent' : 'model';
        pushToast('error', `Could not switch ${item}: ${describeError(reason)}`, { modelSwitch: !!search });
      }
    }
  }

  // Plan is a persisted safety boundary. Only an explicit user action may
  // change it, and queued prompts must retain the mode they were queued in.
  function showEnableEditing(board: WorkbenchState, parent = workerParentId(board)): boolean {
    return parent === null &&
      (board.mode === 'plan' || (board.mode === 'explore' && board.activeSessionId === null));
  }

  function canEnableEditing(cur: AppState, parent = workerParentId(cur.board)): boolean {
    return (
      cur.phase === 'ready' &&
      showEnableEditing(cur.board, parent) &&
      !cur.board.busy &&
      !cur.board.cancelling &&
      !cur.enablingEditing &&
      !cur.resyncing &&
      !cur.workspaceBusy &&
      !cur.selection &&
      !cur.switchingEffort &&
      !cur.importing &&
      !cur.deleting &&
      cur.pendingSessionId === null &&
      !isUpdateInFlight(cur.update.phase) &&
      queueForSession(queuesRef.current, cur.board.activeSessionId).length === 0
    );
  }

  async function handleEnableEditing(sessionId: string | null, workspacePath: string) {
    const cur = ref.current;
    const target = { activeSessionId: sessionId, workspacePath };
    if (!sameComposerOrigin(target, cur.board) || !canEnableEditing(cur) || sendInFlightRef.current) {
      return;
    }
    update((s) => ({ ...s, enablingEditing: true }));
    try {
      const mode = await enableEditing(sessionId, workspacePath);
      update((s) => ({
        ...s,
        board: sameComposerOrigin(target, s.board) && showEnableEditing(s.board)
          ? setMode(s.board, mode)
          : s.board,
        enablingEditing: false,
      }));
    } catch (reason) {
      update((s) => ({ ...s, enablingEditing: false }));
      pushToast('error', describeError(reason));
    }
  }

  function handleSetAgent(agent: string): boolean {
    const cur = ref.current;
    if (state.selectionRevision !== cur.selectionRevision || pickerBlocked(cur) ||
        cur.board.mode === 'explore' || cur.modelPickerOpen) return false;
    return agent === cur.board.agent ||
      changeSelection({ kind: 'agent', agent }, cur.selectionRevision);
  }

  /**
   * T65: `⌘.` / `⇧⌘.` cycle Build ↔ custom primary agents (wrap). A clean
   * no-op with no toast when no custom primary agents are loaded, matching
   * OpenCode's `agent.cycle`; while busy it shows the safe refusal toast.
   */
  function cycleAgent(reverse = false) {
    const cur = ref.current;
    if (cur.phase !== 'ready') return;
    if (cur.board.agents.length === 0) return;
    if (selectionBusy(cur.board) || cur.board.cancelling) {
      pushToast('error', 'Finish the running turn before switching agents.');
      return;
    }
    if (cur.board.mode === 'explore') {
      pushToast('info', 'Explore sessions run read-only; custom agents are unavailable.');
      return;
    }
    if (pickerBlocked(cur)) return;
    const next = nextAgentId(cur.board.agent, cur.board.agents, reverse);
    if (next === null || next === cur.board.agent) return;
    handleSetAgent(next);
  }

  const displayedEffort = useMemo(() => effortOwner(state.board), [
    state.board.activeSessionId, state.board.workspacePath, state.board.agent, state.board.modelId,
    state.board.mode, state.board.reasoningEffort,
  ]);

  async function handleSelectReasoningEffort(effort: ReasoningEffort | null) {
    const cur = ref.current;
    const selection = { ...displayedEffort, effort };
    if (state.selectionRevision !== cur.selectionRevision || effortBlocked(cur) ||
        !ownsEffortSelection(cur.board, selection) ||
        sendInFlightRef.current || mcpPromptBusyRef.current ||
        drainingRef.current === queueStorageKey(cur.board.activeSessionId)) return;

    update((s) => ({ ...s, switchingEffort: selection }));
    try {
      const snapshot = await setReasoningEffort(effort, selection.target);
      const current = ref.current;
      if (current.switchingEffort !== selection) return;
      const board = applyEffortSelection(current.board, selection, snapshot);
      update((s) => ({
        ...s, board, switchingEffort: null,
        draftEffort: board !== current.board && board.activeSessionId === null ? effort ?? 'default' : s.draftEffort,
      }));
      if (board === current.board) return;
      const label = snapshot.reasoning_variants.find(
        (variant) => variant.id === (effort ?? 'default'),
      )?.label ?? effort ?? 'Default';
      pushToast('success', `Reasoning variant: ${label}.`);
    } catch (reason) {
      if (ref.current.switchingEffort !== selection) return;
      update((s) => ({ ...s, switchingEffort: null }));
      pushToast('error', `Could not change the reasoning variant: ${describeError(reason)}`);
    }
  }

  /**
   * Cycle the active model's reasoning variant in catalog order (Default first,
   * wrapping back to Default). Shared by mod+shift+d and the palette command;
   * non-reasoning models expose only Default and no-op.
   */
  function cycleReasoningVariant() {
    const cur = ref.current;
    if (effortBlocked(cur)) return;
    const next = nextReasoningVariant(cur.board.reasoningVariants, displayedEffort.previous);
    if (next === null) return;
    void handleSelectReasoningEffort(next.id === 'default' ? null : next.id);
  }

  /**
   * T71: enter the ephemeral new-thread workbench (`activeSessionId === null`).
   *
   * No SQLite row is created: the host only clears its displayed session
   * (`begin_new_thread`); the first `send_prompt` creates the session on demand
   * and adopts it through the existing T65/T23/T60 path. A running turn is
   * left untouched (T64): the host snapshot reports `session: null`, `busy:
   * true` and `running_session_id`, the hidden live view is captured first so
   * "Go to running session" keeps the in-flight streaming, and the composer
   * shows the T64 running-elsewhere notice + lock.
   *
   * The single saved `new` draft + intent record are restored (text and
   * non-default agent/model/access), so New session / the draft row never
   * silently discard what the user already typed or picked.
   */
  async function enterNewThread(): Promise<void> {
    flushPendingDeltas();
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (cur.board.activeSessionId === null) {
      // Already on the single ephemeral draft: surface/focus it, keep its text.
      update((s) => ({
        ...s,
        view: 'workbench',
        inspectorOpen: false,
        focusSignal: s.focusSignal + 1,
      }));
      return;
    }
    captureHiddenRunningView();
    update((s) => ({ ...s, pendingSessionId: '__new__' }));
    try {
      const snapshot = await beginNewThread();
      const current = ref.current;
      if (current.pendingSessionId !== '__new__') return;
      if (snapshot.session !== null || snapshot.workspace_path !== cur.board.workspacePath ||
          !sameComposerOrigin(current.board, cur.board)) {
        update((s) => ({ ...s, pendingSessionId: null }));
        return;
      }
      update((s) => ({
        ...s,
        board: stateFromSnapshot(snapshot, s.board, { fresh: true }),
        draft: draftForSession(null),
        historyCursor: null,
        historyDraft: '',
        newThreadBaselineModelId: snapshot.base_model_id ?? snapshot.model_id,
        pendingSessionId: null,
        view: 'workbench',
        inspectorOpen: false,
        followLatest: true,
        showJump: false,
        focusSignal: s.focusSignal + 1,
      }));
      void refreshProjects(true);
      void refreshHomeOverview(true);
    } catch (reason) {
      update((s) => ({
        ...s,
        board: commandFailed(s.board, `Could not start a new thread: ${describeError(reason)}`),
        pendingSessionId: null,
      }));
    }
  }

  /**
   * T71: New session is lazy. It never creates a DB row and an untouched new
   * thread leaves no sidebar/Inbox row. While already on the single ephemeral
   * new-thread draft, New session reuses it (focuses the composer) rather than
   * discarding typed text, staged content or non-default choices.
   */
  async function handleNewSession() {
    flushPendingDeltas();
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    const choices = checkoutChoices();
    if (!choices.length || (cur.worktrees && !choices.some((row) => row.repo_root === cur.worktrees?.repo_root))) {
      await enterNewThread();
      return;
    }
    await startWithCheckout(cur, choices);
  }

  function recoverUnassignedDraft(workspace: string, owner: number, content: DraftContent) {
    const cur = ref.current;
    const book = draftBookRef.current;
    if (cur.board.workspacePath !== workspace || cur.composerOwner !== owner ||
        cur.board.activeSessionId !== null || cur.draft || cur.quotes.length ||
        cur.pendingAttachments.length || cur.attachmentRead || pickerBlocked(cur) ||
        cur.modelPickerOpen || cur.paletteOpen || firstSendRef.current || sendInFlightRef.current ||
        book.unassigned !== content || draftAt(book, workspace)) return;
    // Assign ownership and consume the quarantine together. Never start a
    // turn or restore a command override or permission from unscoped data.
    const next = patchDraft({ entries: book.entries }, workspace, { ...content, held: true });
    const saved = draftAt(next, workspace);
    if (!saved || !saveWorkspaceDrafts(next)) {
      pushToast('error', 'The draft could not be saved. Try again after freeing some space.');
      return;
    }
    draftBookRef.current = next;
    setDraftBook(next);
    setDraftStorageFailed(false);
    composerScroll.forget(workspace, null);
    draftsRef.current = projectPending(draftsRef.current, saved.text);
    setDraftsRevision((revision) => revision + 1);
    queuesRef.current = projectPending(queuesRef.current, saved.queue);
    setQueues(queuesRef.current);
    if (saved.queue) heldQueuesRef.current.add(NEW_THREAD_QUEUE_KEY);
    update((s) => ({
      ...s, draft: saved.text ?? '', historyCursor: null, historyDraft: '', focusSignal: s.focusSignal + 1,
    }));
  }

  /** T71: the rail/Inbox "New thread" draft row was clicked. */
  async function handleOpenNewThreadDraft() {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure || isUpdateInFlight(cur.update.phase)) {
      return;
    }
    if (cur.board.activeSessionId === null) {
      update((s) => ({
        ...s,
        view: 'workbench',
        setupReconfigure: false,
        workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
        followLatest: true,
        showJump: false,
        focusSignal: s.focusSignal + 1,
      }));
      return;
    }
    await enterNewThread();
  }

  function forkNavigationBlocked(cur: AppState) {
    return historySwitchBlocked(cur) ??
      (workbenchInputAvailable(cur) ? undefined : 'Finish the current action first');
  }

  // `focusComposer` is false for Alt+Up/Down session navigation so focus stays
  // where it was (usually the transcript) and the next alt+up/down still works;
  // sidebar clicks keep focusing the composer as before.
  async function handleSelectSession(
    sessionId: string,
    options: {
      focusComposer?: boolean | (() => boolean); fork?: ForkScope; worker?: WorkerChoice;
      localOnly?: boolean; localTab?: TabDestination;
    } = {},
  ) {
    const { fork, worker } = options;
    const focusComposer = () => typeof options.focusComposer === 'function'
      ? options.focusComposer() : options.focusComposer !== false;
    flushPendingDeltas();
    const cur = ref.current;
    if (worker && (worker.id !== sessionId || workerNavigationBlocked(cur) ||
        !sameWorkerChoice(workerFamilyFor(cur), worker))) return;
    // A fork link is scoped to the displayed chat, even if a stale click or
    // a newer project overview still identifies its target elsewhere.
    if (fork && (forkNavigationBlocked(cur) ||
        !canOpenFork(forkLinks(cur.board, cur.pendingDelete?.hiddenIds), fork, sessionId))) return;
    if (
      cur.phase !== 'ready' ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (cur.pendingDelete !== null && cur.pendingDelete.hiddenIds.includes(sessionId)) {
      pushToast('info', 'Session deleted.');
      return;
    }
    if (sessionId === cur.board.activeSessionId) {
      ensureTabForSession(sessionId);
      // T31: selecting the already-active thread still counts as opening it and
      // clears its manual unread mark (OpenCode clears on open/select).
      clearSessionUnread(sessionId);
      update((s) => ({
        ...s,
        view: 'workbench',
        ...returningTabFocus(s),
      }));
      return;
    }
    // T64: tabs / Go to running / session links may point at a session in
    // another workspace. The cross-workspace opener snapshots that workspace,
    // keeps a running turn alive (view-while-running) and handles pending
    // delete flush, drafts, unread and tab sync.
    if (!fork && !worker && sessionIsInAnotherWorkspace(sessionId)) {
      if (options.localOnly) return;
      await handleOpenSession(sessionId);
      return;
    }
    // T56/T64: switching to a sibling session while a turn runs must not
    // cancel it. Capture the running session's live view so returning mid-turn
    // keeps the in-flight streaming; the host builds a display runtime for
    // another model/workspace without touching the running runtime.
    captureHiddenRunningView();
    update((s) => ({ ...s, pendingSessionId: sessionId }));
    const entryFocus = sessionEntryFocus();
    const releaseStaleLink = () => {
      const now = ref.current;
      if ((!fork && !worker && !options.localTab) ||
          (now.pendingSessionId === sessionId && sameComposerOrigin(cur.board, now.board) &&
          (!options.localTab || cur.composerOwner === now.composerOwner) &&
          (!worker || (cur.composerOwner === now.composerOwner && sameWorkerChoice(workerFamilyFor(now), worker))))) {
        return false;
      }
      if (ref.current.pendingSessionId === sessionId) update((s) => ({ ...s, pendingSessionId: null }));
      return true;
    };
    const beforeAdmission = handoffRevision.current;
    try {
      let detail = fork
        ? await loadForkRelative(sessionId, fork.fromSessionId, fork.workspace)
        : await loadSession(sessionId);
      if (releaseStaleLink()) return;
      const destination = options.localTab;
      if (destination && (detail.session.id !== destination.sessionId || detail.session.parent_id !== null ||
          detail.session.created_at !== destination.createdAt || ref.current.board.workspacePath !== destination.workspace ||
          detail.messages.some((row) => row.session_id !== destination.sessionId))) {
        throw new Error('This tab changed while opening. Select the chat again.');
      }
      if (worker && (detail.session.id !== worker.id || detail.session.parent_id !== worker.parentId ||
          detail.messages.some((row) => row.session_id !== worker.id))) {
        throw new Error('The conversation changed. Reopen the worker list to try again.');
      }
      if (fork && (detail.session.id !== sessionId || detail.session.parent_id !== null ||
          detail.messages.some((row) => row.session_id !== sessionId) ||
          (cur.board.activeSession?.fork_origin?.session_id !== sessionId && detail.session.fork_origin &&
            detail.session.fork_origin.session_id !== fork.fromSessionId))) {
        throw new Error('The returned chat does not match this fork.');
      }
      if (handoffRevision.current !== beforeAdmission && ref.current.board.workspacePath === cur.board.workspacePath) {
        // Receipts may arrive during load_session for either the incoming or
        // outgoing display. Flush before caching, and keep only live roots in
        // this workspace. A completed turn has already left the running set.
        flushPendingDeltas();
        const current = ref.current.board;
        const admitted = runningSessionIdsOf(current).filter((id) => {
          if (id === current.activeSessionId) return current.streamingTurnId?.startsWith('handoff-');
          const cached = hiddenRunningRef.current.get(id);
          return cached?.handoffOnly && cached.workspacePath === current.workspacePath;
        });
        if (admitted.length) {
          captureHiddenRunningView();
          detail = keepAdmittedTurns(detail, admitted);
        }
      }
      const nextDraft = draftForSession(detail.session.id);
      const nextBoard = mergeHiddenRunningView(
        stateFromSessionDetail(ref.current.board, detail),
        detail.messages,
        detail.session.id,
        detail.busy === true,
        detail.running_session_id ?? null,
      );
      update((s) => ({
        ...s,
        board: nextBoard,
        draft: nextDraft,
        historyCursor: null,
        historyDraft: '',
        pendingSessionId: null,
        view: 'workbench',
        workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
        followLatest: true,
        showJump: false,
        ...(focusComposer() ? entryFocus(s, nextBoard.activeSessionId) : null),
      }));
      // T31: opening a session marks it read.
      clearSessionUnread(sessionId);
      clearSessionUnread(detail.session.id);
    } catch (reason) {
      if (releaseStaleLink()) return;
      const message = describeError(reason);
      if (fork && message === FORK_DISCONNECTED) {
        update((s) => ({ ...s, pendingSessionId: null, board: forgetFork(s.board, fork, sessionId) }));
        pushToast('info', message);
      } else if (isTransientSwitchError(message)) {
        // T64: only a concurrent lifecycle/display switch is refused this way;
        // show it quietly and leave the running turn + displayed session as-is.
        update((s) => ({ ...s, pendingSessionId: null }));
        pushToast('info', message);
      } else {
        update((s) => ({
          ...s,
          board: commandFailed(s.board, `Could not open the session: ${message}`),
          pendingSessionId: null,
          view: 'workbench',
        }));
      }
    }
  }

  // --- Session row actions + delete confirmation (T6.2) -------------------
  function currentMenuRow(s: AppState, menu: NonNullable<AppState['sessionMenu']>) {
    if (!menu.anchor.isConnected || !sameProjectPath(menu.displayWorkspace, s.board.workspacePath)) return null;
    if (menu.source === 'search' && (s.view !== 'search' || !menu.anchor.matches('button.session-result-row'))) return null;
    return sessionMenuRow(menu, s.board, s.overview?.sessions ?? [], s.pendingDelete?.hiddenIds ?? []);
  }

  function openSessionMenu(
    sessionId: string,
    anchor: HTMLElement,
    point?: ContextMenuPoint,
    override?: {
      session?: SessionDto; workspacePath?: string; pinMove?: PinGesture;
      source?: SessionMenuTarget['source'];
    },
  ) {
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.setupReconfigure ||
      cur.workspaceOpen ||
      cur.renameOpen ||
      cur.deleteTarget !== null ||
      cur.moveTarget !== null ||
      cur.paletteOpen ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    // T27: right-click opens the same menu at the pointer; the ⋯ trigger still
    // toggles its anchored menu closed when pressed twice.
    if (
      point === undefined &&
      cur.sessionMenu?.sessionId === sessionId &&
      cur.sessionMenu.anchor === anchor
    ) {
      closeSessionMenu(true);
      return;
    }
    hideContextMenu();
    const sectionWorkspace = sectionOwnersFor(cur).get(sessionId)?.workspace;
    const row = override?.session ?? cur.board.sessions.find((entry) => entry.id === sessionId)
      ?? (cur.board.activeSession?.id === sessionId ? cur.board.activeSession : undefined);
    if (!row) return;
    const target = {
      sessionId, anchor, session: { ...row }, displayWorkspace: cur.board.workspacePath,
      workspacePath: override?.workspacePath ?? cur.board.workspacePath,
      source: override?.source ?? (override?.workspacePath ? 'overview' : 'board'),
      pinned: cur.sessionUi.pinned.includes(sessionId),
    } satisfies NonNullable<AppState['sessionMenu']>;
    if (!currentMenuRow(cur, target)) return;
    const selection = cur.tabSelection;
    if (selection?.surface === 'recent' && selection.workspace === sectionWorkspace &&
        selection.ids.length > 1 && selection.ids.includes(sessionId) && anchor.closest('.session-row-wrap')) {
      const label = selection.ids.length + ' selected chats';
      showContextMenu({
        ...(point ?? pointFromElement(anchor)), anchor, label, header: { title: label },
        menuId: 'recent-selection-menu', width: 232, estimatedHeight: 115,
        sections: [{ id: 'selection', items: selectedChatActions(selection, anchor) }],
      });
      return;
    }
    update((s) => ({
      ...s,
      chatWindowOrigin: isTauri() && sessionId === cur.board.activeSessionId
        ? chatWindowTarget(cur, override?.session, override?.workspacePath) : null,
      sessionMenu: {
        ...target,
        sectionWorkspace,
        pinOwner: currentPin(cur, sessionId),
        pinMove: override?.pinMove,
        ...(point ? { point } : {}),
      },
      projectMenuAnchor: null,
    }));
  }

  /** Close the row action menu; `restoreFocus` returns focus to its ⋯ button
   *  (or the row/tab that opened it at the pointer). Restored synchronously:
   *  a queued animation frame could fire after the next menu opened and pull
   *  focus away from it, dismissing that menu through its focus-out handler. */
  function closeSessionMenu(restoreFocus = true, menu = ref.current.sessionMenu) {
    if (!menu || menu !== ref.current.sessionMenu) return;
    update((s) => (s.sessionMenu === menu ? { ...s, sessionMenu: null } : s));
    if (restoreFocus && menu.anchor.isConnected) {
      menu.anchor.focus({ preventScroll: true });
    }
  }

  /** Copy one session value to the clipboard and toast success/failure. */
  async function copySessionValue(value: string, success: string, failure: string) {
    const copied = await copyToClipboard(value);
    pushToast(copied ? 'success' : 'error', copied ? success : failure);
  }

  function handleSessionAction(action: SessionActionId, menu: AppState['sessionMenu']) {
    const cur = ref.current;
    if (!menu || menu !== cur.sessionMenu) return;
    // The host can replace the list before React commits a menu dismissal.
    const session = currentMenuRow(cur, menu);
    if (!session) {
      closeSessionMenu(false, menu);
      return;
    }
    if (action === 'background-tab') {
      closeSessionMenu(true, menu);
      void openBackgroundTab({ ...session, workspace_path: menu.workspacePath }, menu.anchor);
      return;
    }
    if (action === 'chat-window') {
      void launchChatWindow('menu');
      return;
    }
    const sessionId = menu.sessionId;
    closeSessionMenu(false, menu);
    switch (action) {
      case 'stop':
        // T78: targeted background Stop — does not switch the display/project
        // and never cancels any other session's turn.
        void handleStopSessionTurn(sessionId);
        return;
      case 'open':
        // T62: cross-project rows (All-projects sidebar / Home / Search) open
        // their thread directly through `open_session_anywhere` without
        // pre-switching the project.
        void handleOpenSession(sessionId);
        return;
      case 'rename':
        void handleSessionMenuRename(sessionId);
        return;
      case 'fork':
        void handleForkSession(sessionId);
        return;
      case 'move':
        // T89: the row/tab menu already disabled Move for a running session;
        // `openMoveDialog` re-checks and shows the hint as a fallback.
        openMoveDialog(sessionId, sessionTitle(session));
        return;
      case 'section': {
        if (menu.sectionWorkspace) {
          organizeTabs({ workspace: menu.sectionWorkspace, ids: [sessionId] }, menu.anchor);
        }
        return;
      }
      case 'pin-up':
      case 'pin-down':
      case 'pin-newest': {
        const gesture = menu.pinMove;
        if (!gesture || !ownsPin(ref.current, menu.pinOwner) || !gesture.current()) return;
        const { siblings, index } = gesture.target;
        if (siblings[index]?.id !== sessionId || siblings[index]?.createdAt !== session?.created_at) return;
        const destination = action === 'pin-newest' ? 'newest' : index + (action === 'pin-up' ? -1 : 1);
        if (gesture.commit(destination)) menu.anchor.focus({ preventScroll: true });
        return;
      }
      case 'pin-folder': {
        const cur = ref.current;
        const owner = menu.pinOwner;
        if (owner && ownsPin(cur, owner) && session?.created_at === owner.createdAt &&
            (!menu.workspacePath || normalizeProjectPath(menu.workspacePath) === owner.workspace)) {
          openPinDialog({ kind: 'place', workspace: owner.workspace, anchor: menu.anchor, owner,
            folders: cur.sessionUi.pinFolders });
        }
        return;
      }
      case 'pin':
        if (menu.pinned !== ref.current.sessionUi.pinned.includes(sessionId) ||
            (menu.pinOwner && !ownsPin(ref.current, menu.pinOwner))) return;
        handleTogglePinned(sessionId);
        return;
      case 'archive':
        handleToggleArchived(sessionId);
        return;
      case 'unread':
        handleToggleUnread(sessionId);
        return;
      case 'mute':
        handleToggleMuted(sessionId);
        return;
      case 'hide':
        handleToggleHidden(sessionId);
        return;
      case 'copy-id':
        void copySessionValue(
          sessionId,
          'Session ID copied.',
          'Could not copy the session ID to the clipboard.',
        );
        return;
      case 'copy-title':
        void copySessionValue(
          sessionTitle(session),
          'Session title copied.',
          'Could not copy the session title to the clipboard.',
        );
        return;
      case 'copy-project': {
        const projectPath = menu.workspacePath ?? ref.current.board.workspacePath;
        if (projectPath.trim().length === 0) {
          pushToast('error', 'There is no project path to copy.');
          return;
        }
        void copySessionValue(
          projectPath,
          'Project path copied.',
          'Could not copy the project path to the clipboard.',
        );
        return;
      }
      case 'copy-summary':
        void handleCopySanitizedSummary(sessionId);
        return;
      case 'save-json':
      case 'save-markdown':
        void handleSaveSessionExport(action === 'save-markdown' ? 'markdown' : 'json', {
          sessionId, createdAt: session.created_at, workspace: menu.workspacePath,
        });
        return;
      case 'import-json':
        void handleImportSession();
        return;
      default:
        void handleOpenDelete(sessionId);
    }
  }

  // --- T89: move session to another project workspace / worktree -----------
  /**
   * Open the Move session dialog for `sessionId` (from the row kebab,
   * right-click menu, tab → Session actions or the top-bar ⋯ menu). The
   * dialog loads its own target catalog from the host, so this works for
   * cross-project rows too (no project switch first). A running/starting
   * target is refused with the same hint the disabled menu item shows.
   */
  function openMoveDialog(sessionId: string, title: string, proposal?: ProposedMove) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure || isUpdateInFlight(cur.update.phase)) {
      return;
    }
    if (
      runningSessionIdsOf(cur.board).includes(sessionId) ||
      cur.stoppingSessionIds.includes(sessionId)
    ) {
      pushToast('info', MOVE_BUSY_HINT);
      return;
    }
    update((s) => ({
      ...s,
      moveTarget: { sessionId, title, proposal },
      moving: false,
      moveError: null,
      sessionMenu: null,
      projectMenuAnchor: null,
      worktreeMenuAnchor: null,
    }));
  }

  // Only a native, completed request can open this review. Tool result text,
  // replayed history and arbitrary agent events are never treated as requests.
  function showMoveProposal(proposal: ProposedMove, before: AppState) {
    if (!proposal.request_id || lastMoveRequest.current === proposal.request_id) return;
    lastMoveRequest.current = proposal.request_id;
    const cur = ref.current;
    const chat = cur.board.activeSession;
    if (!chat || !windowFocusedRef.current || document.hidden || !primaryComposerAvailable(cur) ||
        cur.board.busy || cur.board.cancelling || !sameComposerOrigin(before.board, cur.board) ||
        before.composerOwner !== cur.composerOwner || before.composerRevision !== cur.composerRevision ||
        chat.id !== proposal.session_id || !proposal.destination || cur.board.workspacePath === proposal.destination ||
        cur.draft || cur.pendingAttachments.length || cur.quotes.length || cur.terminalOpen || cur.shellMode ||
        cur.sideQuestion || cur.goalSession || cur.stoppingSessionIds.includes(chat.id) ||
        queueForSession(queuesRef.current, chat.id).length || queueForSession(queuesRef.current, null).length) {
      void discardSessionMove(proposal.request_id).catch(() => undefined);
      return;
    }
    openMoveDialog(chat.id, sessionTitle(chat), proposal);
  }

  /** Close the Move session dialog unless a move is already in flight. */
  function closeMoveDialog() {
    if (ref.current.moving) return;
    const proposal = ref.current.moveTarget?.proposal;
    if (proposal) void discardSessionMove(proposal.request_id).catch(() => undefined);
    update((s) =>
      s.moveTarget === null && s.moveError === null && !s.moving
        ? s
        : { ...s, moveTarget: null, moving: false, moveError: null },
    );
  }

  /**
   * Confirm the Move dialog: call `move_session`, adopt the returned
   * snapshot, refresh cross-project lists and reveal the moved session in the
   * sidebar. A displayed session keeps its id, transcript, open tab and draft
   * (the host rebuilt the display runtime for the target and the next prompt
   * runs there); a background move leaves the displayed board untouched and
   * the session leaves the active workspace's list. On failure the dialog
   * stays open with the host's clean inline error.
   */
  async function confirmMoveSession(targetPath: string, reviewId: string) {
    flushPendingDeltas();
    const cur = ref.current;
    const target = cur.moveTarget;
    if (
      target === null ||
      cur.moving ||
      cur.phase !== 'ready' ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (
      runningSessionIdsOf(cur.board).includes(target.sessionId) ||
      cur.stoppingSessionIds.includes(target.sessionId)
    ) {
      update((s) => ({ ...s, moveError: MOVE_BUSY_HINT }));
      return;
    }
    update((s) => ({ ...s, moving: true, moveError: null }));
    try {
      const snapshot = await moveSession(target.sessionId, targetPath, reviewId);
      const displayedMoved =
        snapshot.session?.id === target.sessionId &&
        sameProjectPath(snapshot.workspace_path, targetPath);
      update((s) => {
        // Same displayed session for a displayed move: non-fresh hydration
        // keeps session-scoped todos/notices and other sessions' pending
        // permission prompts; background moves keep the live streaming view.
        const nextBoard = stateFromSnapshot(snapshot, s.board);
        return {
          ...s,
          board: displayedMoved ? { ...nextBoard, diagnostics: {} } : nextBoard,
          moving: false,
          moveError: null,
          moveTarget: null,
          sessionMenu: null,
          ...(displayedMoved
            ? {
                view: 'workbench' as const,
                workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
                followLatest: true,
                showJump: false,
                focusSignal: s.focusSignal + 1,
              }
            : {
                // A background session moved to another project: show every
                // project group so the target tree actually renders the row.
                sessionScopeMode: 'all' as const,
              }),
          sidebarReveal: {
            // The moved session's NEW workspace (the dialog's canonical
            // target path). For a background move `snapshot.workspace_path`
            // is still the old displayed workspace.
            path: targetPath,
            sessionId: target.sessionId,
            nonce: (s.sidebarReveal?.nonce ?? 0) + 1,
          },
        };
      });
      lastResyncAtRef.current = Date.now();
      lastTurnCountRef.current = 0;
      lastSessionKeyRef.current = null;
      void refreshProjects(true);
      void refreshHomeOverview(true);
      const source = sectionOwnersFor(cur).get(target.sessionId)?.workspace;
      if (source && source !== targetPath) {
        storeSections(ungroupSessions(ref.current.tabSections, source, [target.sessionId]));
      }
      // Only a confirmed move retires the exact old membership. A partial
      // overview, a project switch, or a failed move proves nothing.
      const pin = currentPin(cur, target.sessionId);
      const live = ref.current.sessionUi;
      if (pin && live.pinFolders === cur.sessionUi.pinFolders && live.pinOrder === cur.sessionUi.pinOrder &&
          !sameProjectPath(pin.workspace, targetPath)) {
        const prior = live.pinFolders ?? [];
        const folders = editPinFolders(prior, { kind: 'assign', owner: pin, folder: null });
        const order = live.pinOrder?.filter((entry) => entry.workspace !== pin.workspace || !samePin(pin, entry));
        if (folders !== prior || order?.length !== live.pinOrder?.length) {
          commitSessionUi(withPinOrder(withPinFolders(live, folders), order ?? []), true);
        }
      }
      pushToast('success', moveSuccessToast(target.title, targetPath));
    } catch (reason) {
      update((s) => ({ ...s, moving: false, moveError: describeError(reason) }));
    }
  }

  /** Retain the local overlay even if native archive storage is unavailable. */
  function commitSessionUi(next: SessionUiState, requireSave: boolean | 'restore' = false) {
    const saved = saveSessionUpdate(ref.current.sessionUi, next);
    if (saved === 'stale') syncPinLayout();
    if (requireSave === 'restore' && saved !== 'ok') {
      pushToast('warning', 'Could not save the restored session. It remains archived.');
      return false;
    }
    if (requireSave && saved !== 'ok') {
      pushToast('warning', saved === 'stale' ? 'Pins changed in another window. Try again.'
        : 'Could not save pinned chats. Your previous pins are unchanged.');
      return false;
    }
    update((s) => ({ ...s, sessionUi: saved === 'stale' ? adoptPinLayout(next, s.sessionUi) : next }));
    return true;
  }

  function syncPinLayout() {
    const latest = readSessionState();
    if (!latest) return;
    update((s) => {
      const sessionUi = adoptPinLayout(s.sessionUi, latest);
      return sessionUi === s.sessionUi ? s : {
        ...s, sessionUi, sessionMenu: null, pinFolderDialog: null,
      };
    });
  }

  function commitPinMove(target: PinTarget, destination: PinDestination, revision: number, owner: number) {
    const cur = ref.current;
    if (pinRevision.current !== revision || owner !== cur.composerOwner || sectionActionBlocked(cur) ||
        cur.tabSectionDialog || cur.tabSelection || cur.preferences.interfaceLayout !== 'side' ||
        target.workspace !== normalizeProjectPath(cur.board.workspacePath)) return false;
    const owners = projectPinOwners(cur);
    if (target.siblings.some((member) => owners.get(member.id) !== member.createdAt)) return false;
    const next = movePin(cur.sessionUi.pinOrder ?? [], target, destination);
    if (!next) return false;
    return commitSessionUi(withPinOrder(cur.sessionUi, next), true);
  }

  function changePins(edit: PinEdit) {
    const cur = ref.current;
    if (sectionActionBlocked(cur) || cur.tabSectionDialog || cur.tabSelection) return;
    const workspace = normalizeProjectPath(cur.board.workspacePath);
    const before = cur.sessionUi.pinFolders ?? [];
    if ('owner' in edit) {
      if (!ownsPin(cur, edit.owner) || (edit.kind === 'assign' && edit.folder && !ownsPinFolder(cur, edit.folder))) return;
    } else if (edit.folder.workspace !== workspace || !before.includes(edit.folder) ||
        (edit.kind !== 'collapse' && !ownsPinFolder(cur, edit.folder))) return;
    const next = editPinFolders(before, edit);
    if (next === before || !commitSessionUi(withPinFolders(cur.sessionUi, next), true) ||
        edit.kind === 'collapse') return;
    const revision = pinRevision.current;
    const affected = 'owner' in edit ? [edit.owner] : edit.folder.members;
    const message = edit.kind === 'dissolve' ? 'Folder removed. Chats kept pinned.'
      : edit.kind === 'rename' ? 'Pin folder updated.' : edit.kind === 'create' ? 'Pin folder created.' : 'Pin moved.';
    const toast = pushToast('info', message, {
      action: { label: 'Undo', onClick: () => {
        dismissToast(toast);
        const s = ref.current;
        const owners = projectPinOwners(s);
        if (pinRevision.current !== revision || normalizeProjectPath(s.board.workspacePath) !== workspace ||
            sectionActionBlocked(s) || s.tabSectionDialog || s.tabSelection ||
            affected.some((member) => owners.get(member.id) !== member.createdAt)) {
          pushToast('info', 'The project or pinned chats changed. Undo is unavailable.');
          return;
        }
        commitSessionUi(withPinFolders(s.sessionUi, before), true);
      } },
    });
  }

  function openPinDialog(target: PinDialog) {
    const cur = ref.current;
    if (sectionActionBlocked(cur) || cur.tabSectionDialog || !pinDialogCurrent(cur, target)) return;
    update((s) => ({ ...s, tabSelection: null, pinFolderDialog: target }));
  }

  function finishPinDialog(target: PinDialog | null, edit?: PinEdit) {
    const cur = ref.current;
    if (!target || cur.pinFolderDialog !== target) return;
    update((s) => ({ ...s, pinFolderDialog: null }));
    if (edit && pinDialogCurrent(cur, target)) changePins(edit);
    requestAnimationFrame(() => {
      const s = ref.current;
      if (s.composerOwner !== cur.composerOwner || sectionActionBlocked(s) ||
          s.tabSectionDialog || document.activeElement !== document.body) return;
      const row = target.kind === 'place' && [...document.querySelectorAll<HTMLElement>('.session-row')]
        .find((el) => el.dataset.sessionId === target.owner.id);
      (target.anchor.isConnected ? target.anchor : row || composerFallback())?.focus({ preventScroll: true });
    });
  }

  function pinFolderMenu(folder: PinFolder, anchor: HTMLElement, at: ContextMenuPoint) {
    const cur = ref.current;
    if (sectionActionBlocked(cur) || cur.tabSectionDialog || cur.tabSelection ||
        !cur.sessionUi.pinFolders?.includes(folder)) return;
    const current = () => anchor.isConnected && ref.current.composerOwner === cur.composerOwner &&
      ref.current.sessionUi.pinFolders === cur.sessionUi.pinFolders;
    const enabled = ownsPinFolder(cur, folder);
    showContextMenu({
      ...at, anchor, label: 'Pin folder actions', header: { title: folder.name }, menuId: 'pin-folder-menu',
      width: 238, estimatedHeight: 158,
      sections: [{ id: 'folder', items: [
        { id: 'pin-rename', label: 'Edit folder…', description: 'Change name or color', icon: Pencil, enabled, onSelect: () => {
          if (current()) openPinDialog({ kind: 'name', workspace: folder.workspace, anchor, folder,
            folders: cur.sessionUi.pinFolders });
        } },
        { id: 'pin-dissolve', label: 'Ungroup pins', enabled,
          description: enabled ? 'Keep all chats pinned' : 'Some pins are unavailable',
          onSelect: () => { if (current()) changePins({ kind: 'dissolve', folder }); } },
      ] }],
    });
  }

  function handleTogglePinned(sessionId: string) {
    const cur = ref.current;
    const nowPinned = !isSessionPinned(cur.sessionUi, sessionId);
    if (!commitSessionUi(togglePinned(cur.sessionUi, sessionId), true)) return;
    const owner = sectionOwnersFor(cur).get(sessionId);
    if (nowPinned && owner) storeSections(ungroupSessions(cur.tabSections, owner.workspace, [sessionId]));
    pushToast('success', nowPinned ? 'Session pinned.' : 'Session unpinned.');
  }

  function refreshSessionArchives(afterReplay = false) {
    return archiveSync.refresh((overrides, protectedIds) => {
      const current = ref.current.sessionUi;
      // Another window can edit unrelated legacy flags during an IPC call.
      const stored = afterReplay && readSessionState();
      const base = stored ? { ...current, archived: stored.archived } : current;
      const next = mergeSessionArchives(base, overrides, protectedIds);
      if (next !== current) commitSessionUi(next);
    });
  }

  function dismissArchiveToast() {
    const notice = archiveToast.current;
    if (!notice) return;
    archiveToast.current = null;
    dismissToast(notice.id);
  }

  function offerArchive(batch: ArchiveBatch, direction: SectionDirection, tabsRestored = true) {
    dismissArchiveToast();
    const undo = direction === 'undo';
    const count = batch.owners.length;
    const subject = count === 1 ? 'Session' : count + ' sessions';
    const label = undo ? 'Undo' : 'Redo';
    const message = subject + (undo ? ' archived.' : ' restored.') +
      (tabsRestored ? '' : ' Could not reopen the background tabs.');
    const id = pushToast(tabsRestored ? 'success' : 'info', message, {
      duration: ARCHIVE_TOAST_MS,
      action: {
        archive: true,
        label,
        ariaLabel: label + ' archive' + (count === 1 ? '' : ' of ' + count + ' sessions'),
        onClick: () => {
          if (archiveToast.current?.id === id && ref.current.toasts.some((toast) => toast.id === id)) {
            void replayArchive(batch, direction);
          }
        },
      },
    });
    archiveToast.current = { id, batch, direction };
  }

  function forgetArchive(id: string) {
    archiveHistory.forget(id);
    if (archiveToast.current?.batch.owners.some((owner) => owner.id === id)) dismissArchiveToast();
  }

  function restoreArchiveTabs(batch: ArchiveBatch) {
    const cur = ref.current;
    const tabs = restoredArchiveTabs(cur.preferences.openTabs, batch);
    if (!tabs) return false;
    if (tabs === cur.preferences.openTabs) return true;
    const openTabs = orderedSectionTabs(tabs, cur.tabSections, sectionOwnersFor(cur));
    if (!saveArchiveTabs(cur.preferences, openTabs)) return false;
    update((s) => ({ ...s, preferences: { ...s.preferences, openTabs } }));
    return true;
  }

  async function replayArchive(batch: ArchiveBatch, direction: SectionDirection) {
    const start = ref.current;
    if (archiveReplay.current || archiveBlocked(start) || batch !== archiveHistory.latest(direction)) return;
    archiveReplay.current = batch;
    if (archiveToast.current?.batch === batch) dismissArchiveToast();
    const archived = direction === 'redo';
    const ids = batch.owners.map((owner) => owner.id);

    // Recheck after any older saves finish, and again before adopting the
    // response. The native transaction independently verifies all live rows.
    function source() {
      const cur = ref.current;
      if (archiveReplay.current !== batch || cur.composerOwner !== start.composerOwner ||
          cur.board.workspacePath !== batch.workspace || archiveBlocked(cur) ||
          batch !== archiveHistory.latest(direction)) return;
      const stored = readSessionState();
      if (!stored) return;
      for (const { id, workspace_path, created_at } of batch.owners) {
        const owner = closedOwner(cur, id);
        if (owner?.workspace !== workspace_path || owner.createdAt !== created_at ||
            cur.pendingDelete?.hiddenIds.includes(id) || stored.hidden.includes(id) ||
            cur.sessionUi.hidden.includes(id) || stored.archived.includes(id) === archived ||
            cur.sessionUi.archived.includes(id) === archived) return;
      }
      return { ...cur.sessionUi, archived: stored.archived };
    }

    let sent = false;
    const committed = await archiveSync.replay(ids, async () => {
      if (!source()) return false;
      sent = true;
      return replaySessionArchives(batch.workspace, batch.owners, archived);
    });
    if (archiveReplay.current !== batch) return;
    const base = committed && source();
    archiveReplay.current = null;
    const next = archiveHistory.finish(batch, direction, !!base, Date.now(), start.preferences.openTabs);
    if (!base || !next) {
      if (sent) void refreshSessionArchives(true);
      if (start.composerOwner === ref.current.composerOwner) {
        pushToast('warning', 'Could not verify the archive change. Check archived sessions in Search.');
      }
      return;
    }
    commitSessionUi(mergeSessionArchives(base, Object.fromEntries(ids.map((id) => [id, archived]))));
    offerArchive(next, archived ? 'undo' : 'redo', archived || restoreArchiveTabs(batch));
  }

  function handleToggleArchived(sessionId: string, checkedRestore = false) {
    const cur = ref.current;
    const nowArchived = !isSessionArchived(cur.sessionUi, sessionId);
    const next = mergeSessionArchives(cur.sessionUi, { [sessionId]: nowArchived });
    if (!commitSessionUi(next, checkedRestore ? 'restore' : false)) return;
    const owner = nowArchived && closedOwner(cur, sessionId);
    const saved = archiveSync.set(sessionId, nowArchived);
    if (!owner) {
      forgetArchive(sessionId);
      pushToast('success', nowArchived
        ? 'Session archived. Restore it from Search sessions → Show archived.'
        : 'Session unarchived.');
      return;
    }
    const notice = archiveToast.current;
    const open = notice?.direction === 'undo' && cur.toasts.some((toast) => toast.id === notice.id)
      ? notice.batch : undefined;
    const batch = archiveHistory.record(cur.board.workspacePath, {
      id: sessionId, workspace_path: owner.workspace, created_at: owner.createdAt,
    }, open, Date.now(), cur.preferences.openTabs);
    offerArchive(batch, 'undo');
    void saved.then((ok) => {
      if (ok !== false || ref.current.board.workspacePath !== batch.workspace) return;
      const visible = archiveToast.current?.batch.owners.some((item) => item.id === sessionId);
      forgetArchive(sessionId);
      if (visible) pushToast('warning', 'Could not sync the archive. Restore it from Search sessions → Show archived.');
    });
  }

  /** Search → Show archived → Unarchive: restore a hidden session. */
  function handleUnarchiveSession(sessionId: string, checkedRestore = false) {
    const cur = ref.current;
    if (!isSessionArchived(cur.sessionUi, sessionId)) return;
    if (checkedRestore && !archiveCurrent(cur, sessionId)) {
      pushToast('warning', 'Archived sessions changed. The archive was left unchanged.');
      return;
    }
    handleToggleArchived(sessionId, checkedRestore);
  }

  /** Search → Show hidden → Unhide (T31): restore a hidden session. */
  function handleUnhideSession(sessionId: string) {
    const cur = ref.current;
    if (!isSessionHidden(cur.sessionUi, sessionId)) return;
    commitSessionUi(toggleHidden(cur.sessionUi, sessionId));
    pushToast('success', 'Session unhidden.');
  }

  function markUnreadFor(sessionId: string, failure?: TabFailure) {
    // A new completion can arrive for an already unread row during verification.
    homeReadRevision.current++;
    const cur = ref.current;
    const sessionUi = markSessionUnread(cur.sessionUi, sessionId);
    if (sessionUi !== cur.sessionUi) commitSessionUi(sessionUi);
    if (failure) {
      update((s) => ({
        ...s, tabFailures: [...s.tabFailures.filter((item) => item.sessionId !== sessionId), failure],
      }));
    }
  }

  /**
   * T31: opening/viewing a thread clears its manual/auto unread mark
   * (OpenCode's viewed watermark + `unread::read`). No-op when not marked.
   */
  function clearSessionUnread(sessionId: string | null | undefined) {
    if (typeof sessionId !== 'string' || sessionId.length === 0) return;
    const cur = ref.current;
    const next = markSessionRead(cur.sessionUi, sessionId);
    if (next !== cur.sessionUi) commitSessionUi(next);
  }

  /**
   * T31 menu action: Mark as unread / Mark as read. Marking the *active* thread
   * unread while it is on screen stays marked until it is selected again or
   * the user returns to the workbench (the view effect clears only on a route
   * change, not when this state updates).
   */
  function handleToggleUnread(sessionId: string) {
    const cur = ref.current;
    const next = toggleUnread(cur.sessionUi, sessionId);
    commitSessionUi(next);
    pushToast('success', isSessionUnread(next, sessionId) ? 'Marked as unread.' : 'Marked as read.');
  }

  /** T31 menu action: Mute / Unmute. Persists until unmuted; never auto-clears. */
  function handleToggleMuted(sessionId: string) {
    const cur = ref.current;
    const next = toggleMuted(cur.sessionUi, sessionId);
    commitSessionUi(next);
    pushToast('success', isSessionMuted(next, sessionId) ? 'Session muted.' : 'Session unmuted.');
  }

  /** T31 menu action: Hide / Unhide. The active row stays visible until switched away. */
  function handleToggleHidden(sessionId: string) {
    const cur = ref.current;
    const next = toggleHidden(cur.sessionUi, sessionId);
    commitSessionUi(next);
    pushToast(
      'success',
      isSessionHidden(next, sessionId)
        ? 'Session hidden. Restore it from Search sessions → Show hidden.'
        : 'Session unhidden.',
    );
  }

  // Rename targets the active session through the existing modal. For a
  // non-active row, open that thread first (so the modal edits the right one)
  // and only then show the modal.
  async function handleSessionMenuRename(sessionId: string) {
    let cur = ref.current;
    if (cur.pendingDelete !== null && cur.pendingDelete.hiddenIds.includes(sessionId)) {
      pushToast('info', 'Session deleted.');
      return;
    }
    const inBoard =
      cur.board.sessions.some((entry) => entry.id === sessionId) ||
      cur.board.activeSessionId === sessionId;
    if (!inBoard) {
      // Cross-workspace Home/Search row: switch to the session's workspace
      // (the same path as opening the row) so Rename edits the right thread.
      if (cur.board.busy || cur.board.cancelling) {
        pushToast('info', 'Wait for the current turn to finish before renaming another session.');
        return;
      }
      await handleOpenSession(sessionId);
      cur = ref.current;
      if (cur.board.activeSessionId !== sessionId) return;
      handleOpenRename();
      return;
    }
    if (cur.board.activeSessionId !== sessionId) {
      if (cur.board.busy) {
        pushToast('info', 'Wait for the current turn to finish before renaming another session.');
        return;
      }
      await handleSelectSession(sessionId, { focusComposer: false });
      const after = ref.current;
      if (after.board.activeSessionId !== sessionId || after.board.busy) return;
    }
    handleOpenRename();
  }

  async function handleForkSession(sessionId?: string) {
    let cur = ref.current;
    const target = sessionId ?? cur.board.activeSessionId;
    if (target === null || target === undefined) {
      pushToast('info', 'Start a conversation before forking.');
      return;
    }
    if (cur.pendingDelete !== null && cur.pendingDelete.hiddenIds.includes(target)) {
      pushToast('info', 'Session deleted.');
      return;
    }
    const inBoard =
      cur.board.sessions.some((entry) => entry.id === target) ||
      cur.board.activeSessionId === target;
    if (
      !inBoard &&
      cur.phase === 'ready' &&
      !cur.setupReconfigure &&
      cur.pendingSessionId === null &&
      !cur.resyncing &&
      !cur.workspaceBusy &&
      cur.renameOpen === false &&
      cur.deleteTarget === null &&
      cur.moveTarget === null &&
      cur.workspaceOpen === false &&
      isUpdateInFlight(cur.update.phase) === false
    ) {
      // Cross-workspace Home/Search row: open its workspace first so
      // fork_session targets the right runtime, then fork that thread.
      if (cur.board.busy || cur.board.cancelling) {
        pushToast('info', 'Turn is running.');
        return;
      }
      await handleOpenSession(target);
      cur = ref.current;
      if (cur.board.activeSessionId !== target) return;
    }
    if (
      cur.phase !== 'ready' ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      cur.workspaceBusy ||
      cur.renameOpen ||
      cur.deleteTarget !== null ||
      cur.workspaceOpen ||
      currentPermission(cur.board.permissions) !== null ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    flushPendingDeltas();
    update((s) => ({
      ...s,
      pendingSessionId: target,
      sessionMenu: null,
      projectMenuAnchor: null,
    }));
    try {
      const snapshot = await forkSession(target);
      lastResyncAtRef.current = Date.now();
      lastTurnCountRef.current = 0;
      lastSessionKeyRef.current = null;
      const nextDraft = draftForSession(snapshot.session?.id ?? null);
      update((s) => ({
        ...s,
        board: stateFromSnapshot(snapshot, undefined, { fresh: true }),
        draft: nextDraft,
        historyCursor: null,
        historyDraft: '',
        pendingSessionId: null,
        view: 'workbench',
        workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
        followLatest: true,
        showJump: false,
        focusSignal: s.focusSignal + 1,
      }));
      void refreshProjects(true);
      void refreshHomeOverview(true);
      void refreshComposerMenu(true);
      pushToast('success', 'Session forked.');
    } catch (reason) {
      update((s) => ({ ...s, pendingSessionId: null }));
      pushToast('error', `Could not fork the session: ${describeError(reason)}`);
    }
  }

  // T36: fork the conversation through the end of the selected message's turn
  // into a new session (opened as the active session + tab). The backend is
  // read-only on the source and never cancels a running turn, so a busy turn
  // is refused up front with the same wording the host uses.
  async function handleForkFromMessage(messageId: string) {
    flushPendingDeltas();
    let cur = ref.current;
    const sessionId = cur.board.activeSessionId;
    if (sessionId === null) {
      pushToast('info', 'Start a conversation before forking.');
      return;
    }
    if (cur.board.busy || cur.board.cancelling) {
      pushToast('info', FORK_BUSY_MESSAGE);
      return;
    }
    if (
      cur.phase !== 'ready' ||
      cur.forkingMessageId !== null ||
      cur.rewinding ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      cur.workspaceBusy ||
      cur.renameOpen ||
      cur.deleteTarget !== null ||
      cur.rewindTarget !== null ||
      cur.moveTarget !== null ||
      cur.workspaceOpen ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    update((s) => ({
      ...s,
      pendingSessionId: sessionId,
      forkingMessageId: messageId,
    }));
    try {
      const snapshot = await forkSessionFromMessage(sessionId, messageId);
      lastResyncAtRef.current = Date.now();
      lastTurnCountRef.current = 0;
      lastSessionKeyRef.current = null;
      const nextDraft = draftForSession(snapshot.session?.id ?? null);
      update((s) => ({
        ...s,
        board: stateFromSnapshot(snapshot, undefined, { fresh: true }),
        draft: nextDraft,
        historyCursor: null,
        historyDraft: '',
        forkingMessageId: null,
        pendingSessionId: null,
        view: 'workbench',
        workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
        followLatest: true,
        showJump: false,
        focusSignal: s.focusSignal + 1,
      }));
      void refreshProjects(true);
      void refreshHomeOverview(true);
      void refreshComposerMenu(true);
      pushToast('success', FORKED_TOAST);
    } catch (reason) {
      update((s) => ({ ...s, forkingMessageId: null, pendingSessionId: null }));
      pushToast('error', forkFailureMessage(describeError(reason)));
    }
  }

  // T36: "Rewind to here…" opens the short destructive confirmation. A turn
  // that is running/cancelling (or a pending permission/resync) keeps Confirm
  // disabled with the refusal inline; the host refuses identically and never
  // cancels the turn.
  function handleRewindToMessage(messageId: string) {
    const cur = ref.current;
    const sessionId = cur.board.activeSessionId;
    if (sessionId === null) return;
    if (
      cur.phase !== 'ready' ||
      cur.rewinding ||
      cur.forkingMessageId !== null ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      cur.renameOpen ||
      cur.deleteTarget !== null ||
      cur.rewindTarget !== null ||
      cur.moveTarget !== null ||
      cur.workspaceOpen ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    update((s) => ({
      ...s,
      rewindTarget: { sessionId, messageId },
      rewindError: null,
    }));
  }

  function closeRewindModal() {
    const cur = ref.current;
    if (cur.rewinding) return;
    update((s) => ({ ...s, rewindTarget: null, rewindError: null }));
  }

  async function confirmRewind() {
    const cur = ref.current;
    const target = cur.rewindTarget;
    if (target === null || cur.rewinding) return;
    const sameWorkspaceRunning = sameWorkspaceRunningIdsFor({
      runningSessionIds: runningSessionIdsOf(cur.board),
      workspacePath: cur.board.workspacePath,
      boardSessionIds: cur.board.sessions.map((session) => session.id),
      activeSessionId: cur.board.activeSessionId,
      overviewSessions: cur.overview?.sessions,
      hidden: hiddenRunningRef.current,
    });
    if (
      cur.board.busy ||
      cur.board.cancelling ||
      sameWorkspaceRunning.length > 0 ||
      cur.resyncing ||
      cur.pendingSessionId !== null ||
      currentPermission(cur.board.permissions) !== null
    ) {
      update((s) => ({
        ...s,
        rewindError:
          cur.board.busy || cur.board.cancelling
            ? REWIND_BUSY_MESSAGE
            : sameWorkspaceRunning.length > 0
              ? REWIND_WORKSPACE_BUSY_MESSAGE
              : REWIND_BUSY_MESSAGE,
      }));
      return;
    }
    flushPendingDeltas();
    update((s) => ({ ...s, rewinding: true, rewindError: null }));
    try {
      const snapshot = await rewindSessionToMessage(target.sessionId, target.messageId);
      lastResyncAtRef.current = Date.now();
      lastTurnCountRef.current = 0;
      lastSessionKeyRef.current = null;
      // Queued follow-ups were composed for the conversation state that is
      // being removed; drop them for the rewound session only (drafts stay).
      const store = queuesRef.current;
      const cleared = clearQueuedPrompts(store, target.sessionId);
      if (cleared !== store) commitQueues(cleared);
      update((s) => {
        if (s.board.activeSessionId !== target.sessionId) {
          return { ...s, rewinding: false, rewindTarget: null, rewindError: null };
        }
        return {
          ...s,
          board: { ...stateFromSnapshot(snapshot, s.board, { resetTodos: true }), diagnostics: {} },
          rewinding: false,
          rewindTarget: null,
          rewindError: null,
          historyCursor: null,
          historyDraft: '',
          followLatest: true,
          showJump: false,
          focusSignal: s.focusSignal + 1,
          reviewRefreshKey: dockTabOpen(s.workspaceDock, 'review')
            ? s.reviewRefreshKey + 1
            : s.reviewRefreshKey,
        };
      });
      pushToast('success', REWOUND_TOAST);
    } catch (reason) {
      const message = rewindFailureMessage(describeError(reason));
      update((s) => ({ ...s, rewinding: false, rewindError: message }));
      pushToast('error', message);
    }
  }

  async function handleOpenDelete(sessionId: string | null) {
    let cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.deleteTarget !== null ||
      cur.moveTarget !== null ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (sessionId === null) {
      pushToast('info', 'Start a conversation before deleting.');
      return;
    }
    if (cur.pendingDelete !== null && cur.pendingDelete.hiddenIds.includes(sessionId)) {
      pushToast('info', 'Session deleted.');
      return;
    }
    const inBoard =
      cur.board.sessions.some((entry) => entry.id === sessionId) ||
      cur.board.activeSessionId === sessionId;
    if (!inBoard) {
      // Cross-workspace Home/Search row: switch to its workspace first so
      // delete_session validates the target in the right runtime.
      if (cur.board.busy || cur.board.cancelling) {
        pushToast('info', 'Turn is running.');
        return;
      }
      await handleOpenSession(sessionId);
      cur = ref.current;
      if (
        cur.board.activeSessionId !== sessionId &&
        !cur.board.sessions.some((entry) => entry.id === sessionId)
      ) {
        pushToast('error', 'That session is no longer available.');
        return;
      }
    }
    const session =
      cur.board.sessions.find((entry) => entry.id === sessionId) ??
      (cur.board.activeSession?.id === sessionId ? cur.board.activeSession : null);
    const review = deletionReview(cur.board.workspacePath, cur.board.sessions, sessionId);
    if (!session || !review) {
      pushToast('error', 'That session is no longer available. Refresh the session list.');
      return;
    }
    update((s) => ({
      ...s,
      deleteTarget: { id: session.id, title: sessionTitle(session), review, reviewId: null },
      deleteError: null,
      deleting: false,
      sessionMenu: null,
      projectMenuAnchor: null,
    }));
    try {
      const reviewId = await prepareSessionDelete(sessionId, review, cur.pendingDelete?.reviewId ?? null);
      if (typeof reviewId !== 'string' || !reviewId) throw new Error('Could not prepare deletion.');
      const { deleteTarget, board, phase } = ref.current;
      if (deleteTarget?.review !== review || phase !== 'ready' ||
          !deletionStillCurrent(review, board.workspacePath, board.sessions, sessionId)) {
        retireDeleteReview(reviewId);
        throw new Error('The chat or its workers changed. Close and review the deletion again.');
      }
      update((s) => ({ ...s, deleteTarget: { ...deleteTarget, reviewId } }));
    } catch (reason) {
      if (ref.current.deleteTarget?.review !== review) return;
      update((s) => ({ ...s, deleteError: describeError(reason) }));
    }
  }

  function retireDeleteReview(reviewId: string) {
    // A dropped cancellation also expires on the host. Never commit on error.
    void discardSessionDelete(reviewId).catch(() => undefined);
  }

  function closeDeleteModal() {
    if (ref.current.deleting) return;
    const reviewId = ref.current.deleteTarget?.reviewId;
    if (reviewId) retireDeleteReview(reviewId);
    update((s) => ({
      ...s,
      deleteTarget: null,
      deleteError: null,
      focusSignal: s.focusSignal + 1,
    }));
  }

  /** Build the pending-delete entry for `target` (target + transitive children). */
  function pendingDeleteEntry(target: NonNullable<AppState['deleteTarget']>, reviewId: string): PendingDeleteEntry {
    const cur = ref.current;
    const hiddenIds = target.review.members.map((row) => row.id);
    const active = cur.board.activeSessionId;
    const restoreId = active !== null && hiddenIds.includes(active) ? active : null;
    return { sessionId: target.id, title: target.title, review: target.review, reviewId, hiddenIds, restoreId };
  }

  /**
   * T31 confirm: close the confirmation and arm the 8 s Undo window. No
   * backend delete is sent here: the target tree is hidden optimistically,
   * the `Session deleted.` toast offers Undo, and the real `delete_session`
   * runs only when the window closes (`commitPendingDelete`). A running turn
   * blocks the confirm inline so the undo window can never cancel a live turn.
   */
  async function confirmDeleteSession() {
    const cur = ref.current;
    const target = cur.deleteTarget;
    if (!target?.reviewId || cur.deleting) return;
    if (cur.phase !== 'ready' || cur.resyncing || isUpdateInFlight(cur.update.phase)) {
      update((s) => ({ ...s, deleteError: 'The workspace is busy; try again in a moment.' }));
      return;
    }
    if (!deletionStillCurrent(target.review, cur.board.workspacePath, cur.board.sessions, target.id)) {
      update((s) => ({ ...s, deleteError: 'The chat or its workers changed. Close and review the deletion again.' }));
      return;
    }
    const running = new Set(runningSessionIdsOf(cur.board));
    if (cur.board.busy || cur.board.cancelling ||
        [...target.review.members, ...target.review.parents].some((row) => running.has(row.id))) {
      update((s) => ({
        ...s,
        deleteError: 'Turn is running. Stop it first, then delete.',
      }));
      return;
    }
    const entry = pendingDeleteEntry(target, target.reviewId);
    update((s) => ({ ...s, deleting: true, deleteError: null }));
    try {
      pendingDeleteHomeRef.current = null;
      // One undo window at a time: a previously pending delete is committed
      // first (its Undo is gone), then this target is armed.
      await getPendingDeleteController().arm(entry);
    } catch (reason) {
      update((s) => ({
        ...s,
        deleting: false,
        deleteError: describeError(reason),
      }));
      return;
    }
    if (entry.restoreId !== null) void navigateAfterPendingDelete(entry);
  }

  /**
   * T31: after hiding the active thread, show a sensible fallback immediately
   * — the newest remaining top-level thread (matching the host's own fallback),
   * or Home when none remain. Nothing is deleted yet. If the thread was not
   * active (or the user is not on the workbench) the current view is kept.
   */
  async function navigateAfterPendingDelete(entry: PendingDeleteEntry) {
    const cur = ref.current;
    if (cur.view !== 'workbench') return;
    if (
      cur.board.activeSessionId !== null &&
      !entry.hiddenIds.includes(cur.board.activeSessionId)
    ) {
      return;
    }
    const next = fallbackSessionId(cur.board.sessions, entry.hiddenIds);
    if (next !== null) {
      await handleSelectSession(next, { focusComposer: false });
      return;
    }
    // Last top-level thread: show Home while the backend still holds the
    // pending thread active; the commit snapshot lands the clean new-thread
    // state (or failure/undo returns to the restored thread).
    pendingDeleteHomeRef.current = entry.sessionId;
    update((s) => ({
      ...s,
      view: 'home',
      projectMenuAnchor: null,
      sessionMenu: null,
      searchInitialQuery: '',
    }));
    void refreshHomeOverview(true);
  }

  /**
   * T31 commit (undo window closed / flushed): send the real `delete_session`.
   * On success: apply the host fallback snapshot when the active thread was in
   * the deleted tree, otherwise drop the tree locally; then clear queues, tabs,
   * pin/archive/unread/mute/hide marks and refresh overview/projects. On
   * failure: restore the rows/selection and raise an error toast — nothing is
   * left optimistically hidden.
   */
  async function commitPendingDelete(entry: PendingDeleteEntry): Promise<void> {
    try {
      const { workspacePath: workspace, sessions } = ref.current.board;
      if (!deletionStillCurrent(entry.review, workspace, sessions, entry.sessionId)) {
        retireDeleteReview(entry.reviewId);
        throw new Error('The chat or its workers changed. Review the deletion again.');
      }
      const snapshot = await deleteSession(entry.sessionId, entry.reviewId);
      const survivors = new Set(snapshot.sessions.map((row) => row.id));
      if (snapshot.session) survivors.add(snapshot.session.id);
      if (snapshot.workspace_path !== workspace || survivors.has(entry.sessionId)) {
        throw new Error('Could not confirm the deletion in this workspace. Refresh and try again.');
      }
      const removedIds = new Set(entry.hiddenIds);
      for (const id of survivors) removedIds.delete(id);
      const removed = [...removedIds];
      directSteers.clear(removedIds);
      setSteerRecoveries(directSteers.recovery);
      // Retire drafts only after the permanent delete succeeds. Pending
      // deletion, Undo, and failed requests must all keep the editor intact.
      const cleanedDrafts = clearSessionDrafts(draftsRef.current, removedIds);
      if (cleanedDrafts !== draftsRef.current) {
        draftsRef.current = cleanedDrafts;
        setDraftsRevision((revision) => revision + 1);
      }
      // Another view can have changed an unrelated draft during the undo window.
      const disk = loadDrafts();
      const keep = clearSessionDrafts(disk, removedIds);
      if (keep !== disk && !saveDrafts(keep)) {
        pushToast('error', 'The chat was deleted, but its saved draft could not be removed from this device.');
      }
      // T23: a deleted tree's queued follow-ups must never linger or send.
      let cleanedQueues = queuesRef.current;
      for (const removedId of removed) {
        composerScroll.forget(workspace, removedId);
        cleanedQueues = clearQueuedPrompts(cleanedQueues, removedId);
        heldQueuesRef.current.delete(queueStorageKey(removedId));
      }
      commitQueues(cleanedQueues);
      if (
        pendingDrainRef.current !== null &&
        removedIds.has(pendingDrainRef.current.sessionId)
      ) {
        pendingDrainRef.current = null;
        clearDrainTimer();
      }
      lastResyncAtRef.current = Date.now();
      lastTurnCountRef.current = 0;
      lastSessionKeyRef.current = null;
      const activeNow = ref.current.board.activeSessionId;
      const activeRemoved = activeNow !== null && removedIds.has(activeNow);
      const navigatedHome = pendingDeleteHomeRef.current === entry.sessionId;
      pendingDeleteHomeRef.current = null;
      if (activeRemoved) {
        // The host picked the fallback (newest remaining top-level) or the
        // clean new-thread state; adopt its snapshot exactly like T6.2 did.
        const sameSession = (snapshot.session?.id ?? null) === activeNow;
        const nextDraft = sameSession
          ? ref.current.draft
          : draftForSession(snapshot.session?.id ?? null);
        update((s) => ({
          ...s,
          board: stateFromSnapshot(snapshot, undefined, { fresh: true }),
          draft: nextDraft,
          historyCursor: sameSession ? s.historyCursor : null,
          historyDraft: sameSession ? s.historyDraft : '',
          pendingDelete: null,
          deleting: s.deleteTarget ? s.deleting : false,
          deleteError: s.deleteTarget ? s.deleteError : null,
          ...(navigatedHome && s.view === 'home' ? { view: 'workbench' as const } : null),
          workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
          followLatest: true,
          showJump: false,
          pendingSessionId: null,
          focusSignal: s.focusSignal + 1,
        }));
      } else {
        // Deleting a non-active thread keeps the active transcript, draft and
        // view untouched; only the deleted tree leaves the session list.
        update((s) => ({
          ...s,
          board: {
            ...s.board,
            sessions: s.board.sessions.filter((session) => !removedIds.has(session.id)),
          },
          pendingDelete: null,
          deleting: s.deleteTarget ? s.deleting : false,
          deleteError: s.deleteTarget ? s.deleteError : null,
        }));
      }
      // T20/T31 overlay cleanup happens only now that the delete committed.
      storeSections(ungroupSessions(ref.current.tabSections, snapshot.workspace_path, removed));
      const uiBefore = ref.current.sessionUi;
      const uiNext = forgetSessions(uiBefore, removed);
      if (uiNext !== uiBefore) commitSessionUi(uiNext);
      // T22: drop the deleted tree's tabs now; the sync effect re-points the
      // active tab to the fallback/new thread.
      const prefsNow = ref.current.preferences;
      const nextTabs = excludeSessionTabs(prefsNow.openTabs, removedIds);
      update((s) => ({
        ...s,
        closedTabs: excludeSessionTabs(s.closedTabs, removedIds),
        fileTabs: s.fileTabs.filter((group) => !group.root || !removedIds.has(group.root)),
        sourceComments: s.sourceComments.filter((note) => !note.session || !removedIds.has(note.session)),
        chatDocks: s.chatDocks.filter((item) => !item.session || !removedIds.has(item.session)),
        navigation: pruneNavigation(s.navigation, s.preferences.openTabs, s.board.workspacePath, removedIds),
      }));
      const snoozedTabs = prefsNow.snoozedTabs.filter((row) => !removedIds.has(row.sessionId));
      if (nextTabs.length !== prefsNow.openTabs.length || snoozedTabs.length !== prefsNow.snoozedTabs.length) {
        const activeTab = prefsNow.openTabs.find((tab) => tab.id === prefsNow.activeTabId);
        updatePreferences({
          openTabs: nextTabs,
          ...(snoozedTabs.length !== prefsNow.snoozedTabs.length ? { snoozedTabs } : null),
          ...(activeTab !== undefined && removedIds.has(activeTab.sessionId)
            ? { activeTabId: null }
            : null),
        });
      }
      void refreshProjects(true);
      void refreshHomeOverview(true);
      void refreshComposerMenu(true);
    } catch (reason) {
      // Backend refused or failed: bring the tree back and say so plainly.
      const navigatedHome = pendingDeleteHomeRef.current === entry.sessionId;
      pendingDeleteHomeRef.current = null;
      update((s) => ({
        ...s,
        pendingDelete: null,
        deleting: s.deleteTarget ? s.deleting : false,
        deleteError: s.deleteTarget ? s.deleteError : null,
        ...(navigatedHome && s.view === 'home' ? { view: 'workbench' as const } : null),
      }));
      pushToast('error', `Could not delete the session: ${describeError(reason)}`);
      void refreshHomeOverview(true);
      void refreshProjects(true);
    }
  }

  /**
   * T31 Undo: the backend never saw a delete, so restoring is purely local —
   * unhide the tree and put the active selection back on it when it was the
   * thread that was active. No delete IPC is sent. If the user has started a
   * turn in the fallback thread, switching back is refused with a toast (the
   * row is still restored).
   */
  async function undoPendingDelete(entry: PendingDeleteEntry) {
    retireDeleteReview(entry.reviewId);
    const navigatedHome = pendingDeleteHomeRef.current === entry.sessionId;
    pendingDeleteHomeRef.current = null;
    update((s) => ({
      ...s,
      pendingDelete: null,
      ...(navigatedHome && s.view === 'home' ? { view: 'workbench' as const } : null),
    }));
    const cur = ref.current;
    if (entry.restoreId === null || !deletionStillCurrent(
      entry.review, cur.board.workspacePath, cur.board.sessions, entry.sessionId,
    )) return;
    if (cur.board.activeSessionId === entry.restoreId) {
      if (cur.view !== 'workbench') update((s) => ({ ...s, view: 'workbench' }));
      return;
    }
    if (cur.pendingSessionId !== null || cur.resyncing || cur.workspaceBusy) return;
    await handleSelectSession(entry.restoreId, { focusComposer: false, localOnly: true });
  }

  // --- Project switcher / workspace ---------------------------------------
  // One shared recent-project menu serves the sidebar header, the composer
  // footer and the top-bar breadcrumb; the anchor element decides placement.
  function openProjectMenu(anchor: HTMLElement) {
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.setupReconfigure ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (cur.projectMenuAnchor === anchor) {
      update((s) => ({ ...s, projectMenuAnchor: null }));
      return;
    }
    hideContextMenu();
    update((s) => ({
      ...s,
      projectMenuAnchor: anchor,
      sessionMenu: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
    }));
    void refreshProjects(true);
  }

  function closeProjectMenu() {
    update((s) => (s.projectMenuAnchor === null ? s : { ...s, projectMenuAnchor: null }));
  }

  /**
   * T62: `scopeCurrent` is passed by the project/scope menu. Choosing a
   * project there still switches/opens its workspace exactly as before, and
   * also pins the sidebar scope to that project (the default auto scope only
   * follows the project count). Home/Settings/worktree project opens leave the
   * scope choice untouched.
   */
  function handleSelectProject(path: string, options: { scopeCurrent?: boolean } = {}) {
    const cur = ref.current;
    closeProjectMenu();
    if (
      cur.workspaceBusy ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (options.scopeCurrent === true && cur.sessionScopeMode !== 'current') {
      update((s) => ({ ...s, sessionScopeMode: 'current' }));
    }
    // Selecting the project that is already open closes the menu and lands on
    // the workbench (from Home/Search this is also the "open current project"
    // action), returning focus to the composer.
    if (sameProjectPath(path, cur.board.workspacePath)) {
      // T31: never re-open the workbench on a thread whose delete is pending.
      if (
        cur.pendingDelete !== null &&
        cur.board.activeSessionId !== null &&
        cur.pendingDelete.hiddenIds.includes(cur.board.activeSessionId)
      ) {
        pushToast('info', 'Session deleted.');
        return;
      }
      update((s) => ({
        ...s,
        view: 'workbench',
        setupReconfigure: false,
        focusSignal: s.focusSignal + 1,
      }));
      return;
    }
    void submitWorkspace(path, undefined, false, { project: true });
  }

  /** T62: project/scope menu's project row — switch workspace + scope to it. */
  function handleSelectScopeProject(path: string) {
    handleSelectProject(path, { scopeCurrent: true });
  }

  /**
   * T62: `All projects` in the project/scope menu. Shows every visible
   * project's sessions grouped in the rail without switching the active
   * workspace (Files / New session keep targeting the current project).
   */
  function handleSelectAllProjects() {
    closeProjectMenu();
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    update((s) =>
      s.sessionScopeMode === 'all'
        ? { ...s, projectMenuAnchor: null }
        : { ...s, sessionScopeMode: 'all', projectMenuAnchor: null },
    );
  }

  function handleOpenFolderFromMenu() {
    closeProjectMenu();
    openWorkspaceDialog();
  }

  // --- Git worktrees (T37) --------------------------------------------------
  // The new-thread picker and Settings → Worktrees share one inventory. Git
  // work runs through the host's list/create/remove commands; opening a
  // worktree reuses the exact open_workspace flow above (submitWorkspace) so
  // tabs/drafts/models/snapshots behave like any project switch.
  function draftWorktreeBlocked(s: AppState): string | undefined {
    const { board } = s;
    if (s.view !== 'workbench' || board.activeSessionId !== null || board.activeSession ||
        board.turns.length || s.shellMode) return 'Start a new chat first';
    if (board.busy || board.cancelling || runningSessionIdsOf(board).length) return 'Wait for running turns to finish';
    if (!workbenchInputAvailable(s, true) || s.worktreeSettingsSaving || s.worktreeBusy ||
        s.sendingTurnId || sendInFlightRef.current || mcpPromptBusyRef.current || firstSendRef.current ||
        s.workspaceDock.expanded) return 'Another action is in progress';
    if (s.pendingAttachments.length || s.quotes.length || s.attachmentRead) return 'Send or remove staged context first';
    if (s.draft && draftAt(draftBookRef.current, board.workspacePath)?.text !== s.draft) {
      return 'Save or clear this draft first';
    }
    if (s.worktreesLoading) return 'Loading worktrees';
    if (s.worktreesError || !worktreesForWorkspace(s.worktrees, board.workspacePath)) {
      return 'Open a Git project with an available checkout';
    }
    return undefined;
  }

  /** Both shortcuts open the same picker as the composer button. Recheck the
   * live owner and inventory before dismissing a palette or acting on its row. */
  function openDraftWorktree(target: 'location' | 'branch', fromPalette = false): boolean {
    const cur = ref.current;
    const anchor = worktreeTriggerRef.current;
    if (cur.paletteOpen !== fromPalette || cur.composerOwner !== state.composerOwner ||
        cur.worktreeMenuAnchor || !anchor?.isConnected || anchor.disabled || draftWorktreeBlocked(cur)) return false;
    if (fromPalette) closePalette(false);
    openWorktreeMenu(anchor, target);
    return true;
  }

  function openWorktreeMenu(anchor: HTMLElement, target: WorktreePickerTarget = 'name') {
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.setupReconfigure ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase) ||
      cur.board.workspacePath.trim().length === 0
    ) {
      return;
    }
    if (cur.worktreeMenuAnchor === anchor) {
      closeWorktreeMenu();
      return;
    }
    hideContextMenu();
    update((s) => ({
      ...s,
      worktreeMenuAnchor: anchor,
      worktreeMenuTarget: target,
      worktreeCreateError: null,
      worktreeActionError: null,
      projectMenuAnchor: null,
      sessionMenu: null,
    }));
    void refreshWorktrees(false);
  }

  function closeWorktreeMenu() {
    if (ref.current.worktreeMenuAnchor === null) return;
    update((s) =>
      s.worktreeMenuAnchor === null
        ? s
        : {
            ...s,
            worktreeMenuAnchor: null,
            worktreeCreateError: null,
            worktreeActionError: null,
          },
    );
  }

  /** True while opening/creating/removing worktrees must be refused. */
  function worktreeSwitchBlocked(): boolean {
    const cur = ref.current;
    return (
      cur.phase !== 'ready' ||
      cur.setupReconfigure ||
      cur.workspaceBusy ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      cur.worktreeBusy !== null ||
      cur.worktreeSettingsSaving ||
      isUpdateInFlight(cur.update.phase)
    );
  }

  function currentWorktreePicker(): boolean {
    const cur = ref.current;
    return !!cur.worktreeMenuAnchor?.isConnected && cur.worktreeMenuAnchor === state.worktreeMenuAnchor &&
      cur.composerOwner === state.composerOwner && cur.worktrees === state.worktrees &&
      !cur.worktreesLoading && !cur.worktreesError && worktreesForWorkspace(cur.worktrees, cur.board.workspacePath) &&
      (cur.worktreeMenuTarget === 'name' || !draftWorktreeBlocked(cur));
  }

  /** Open a listed worktree through the shared project/workspace switch flow. */
  function handleSelectWorktree(path: string) {
    const cur = ref.current;
    if (worktreeSwitchBlocked() || cur.worktreesLoading || cur.worktreesError ||
        cur.worktrees !== state.worktrees || !worktreesForWorkspace(cur.worktrees, cur.board.workspacePath) ||
        !cur.worktrees?.worktrees.some((row) => row.path === path && !row.is_current && !row.prunable)) return;
    const intent = checkoutIntent(cur);
    checkoutReading.current++;
    closeWorktreeMenu();
    closeProjectMenu();
    void submitWorkspace(path).then((opened) => {
      if (opened) void rememberCheckout(intent, path);
    });
  }

  function handleOpenWorktreesFromMenu() {
    closeProjectMenu();
    openSettingsView('worktrees');
  }

  /**
   * Create a worktree from the new-thread picker (`menu`: create + open the
   * new worktree) or Settings (`settings`: create and stay, the row's Open
   * button switches). Resolves true when the surface should clear its form.
   *
   * T48: the host runs the project-level startup script after `git worktree
   * add` and returns `{ worktree, startup }`. Success toasts are exactly
   * `Worktree created.` / `Worktree created; startup finished.`; a failed or
   * timed-out script still opens the worktree and reports a concise error toast
   * (with a View output action) plus the Settings report.
   */
  async function handleCreateWorktree(
    name: string,
    base: string,
    surface: 'menu' | 'settings',
  ): Promise<boolean> {
    const cur = ref.current;
    if (
      worktreeSwitchBlocked() ||
      cur.board.busy ||
      (surface === 'menu' ? !currentWorktreePicker() :
        cur.view !== 'settings' || cur.settingsTab !== 'worktrees') ||
      cur.board.workspacePath !== state.board.workspacePath ||
      cur.worktrees !== state.worktrees || cur.worktreeSettings !== state.worktreeSettings ||
      cur.worktreesLoading || cur.worktreesError || !cur.worktrees ||
      !worktreesForWorkspace(cur.worktrees, cur.board.workspacePath) ||
      cur.worktreeSettingsLoading || cur.worktreeSettingsError || !cur.worktreeSettings ||
      !worktreeSettingsMatch(cur.worktrees, cur.worktreeSettings) ||
      !worktreeBaseOptions(cur.worktrees.branches).some((option) => option.value === base)
    ) {
      return false;
    }
    update((s) => ({ ...s, worktreeBusy: 'create', worktreeCreateError: null }));
    let created: WorktreeCreateResult;
    try {
      created = await createWorktree(cur.board.workspacePath, name.trim(), base || null);
    } catch (reason) {
      update((s) => ({
        ...s,
        worktreeBusy: null,
        worktreeCreateError: s.board.workspacePath === cur.board.workspacePath &&
          (surface !== 'menu' || (s.composerOwner === cur.composerOwner && s.worktreeMenuAnchor === cur.worktreeMenuAnchor))
          ? describeError(reason) : null,
      }));
      return false;
    }
    const info: WorktreeInfo = created.worktree;
    const { startup } = created;
    const startupFailed = worktreeStartupFailed(startup);
    const toast = worktreeCreatedToast(startup);
    const report: WorktreeStartupReport | null =
      startup.status === 'skipped'
        ? null
        : { worktree: info.name, path: info.path, repoRoot: '', result: startup };
    if (ref.current.board.workspacePath === cur.board.workspacePath) await refreshWorktrees(false);
    if (ref.current.board.workspacePath !== cur.board.workspacePath) {
      update((s) => ({ ...s, worktreeBusy: null }));
      pushToast(toast.kind, toast.text);
      return false;
    }
    // The report is scoped to the repository that ran the script (the base
    // repo stays the same when opening the new worktree). A skipped run clears
    // any older report so it never looks current.
    const repoRoot = ref.current.worktrees?.repo_root ?? '';
    update((s) => ({
      ...s,
      worktreeStartupReport: report === null ? null : { ...report, repoRoot },
    }));
    const toastExtras: { action?: ToastAction } = startupFailed
      ? {
          action: {
            label: 'View output',
            ariaLabel: 'View startup script output in Settings',
            onClick: () => openSettingsView('worktrees'),
          },
        }
      : {};
    if (surface === 'settings') {
      update((s) => ({ ...s, worktreeBusy: null, worktreeCreateError: null }));
      pushToast(toast.kind, toast.text, toastExtras);
      return true;
    }
    // A startup script can take long enough for the user to dismiss the
    // picker, edit the draft or change chats. Creation is already complete.
    // Only follow it into the checkout while the initiating picker still
    // owns the unchanged composer and Git confirms the returned location.
    const latest = { ...ref.current, worktreeBusy: null };
    if (!latest.worktreeMenuAnchor?.isConnected || latest.worktreeMenuAnchor !== cur.worktreeMenuAnchor ||
        latest.composerOwner !== cur.composerOwner || latest.composerRevision !== cur.composerRevision ||
        latest.paletteOpen || !workbenchInputAvailable(latest, true) ||
        (cur.worktreeMenuTarget !== 'name' && draftWorktreeBlocked(latest)) ||
        latest.worktreesLoading || !worktreesForWorkspace(latest.worktrees, latest.board.workspacePath) ||
        !latest.worktrees?.worktrees.some((row) => row.path === info.path && !row.is_current && !row.prunable)) {
      update((s) => ({ ...s, worktreeBusy: null }));
      pushToast(toast.kind, toast.text + ' Open it from Worktrees.', toastExtras);
      return true;
    }
    // Keep the picker open (and its inline error visible) when the new
    // worktree was created but open_workspace failed: do not yank focus back
    // to the composer — a focus move would dismiss the popover.
    const intent = checkoutIntent(cur);
    const opened = await submitWorkspace(
      info.path,
      toast.text,
      true,
      { kind: toast.kind, ...toastExtras },
    );
    if (opened) {
      void rememberCheckout(intent, info.path);
      update((s) => ({
        ...s,
        worktreeBusy: null,
        worktreeCreateError: null,
        worktreeMenuAnchor: null,
      }));
      return true;
    }
    update((s) => ({
      ...s,
      worktreeBusy: null,
      worktreeCreateError: `Created worktree ${info.name}, but could not open it: ${
        s.workspaceError ?? 'unknown error'
      }`,
    }));
    return false;
  }

  /**
   * T48: save (or clear with a blank script) the project-level worktree
   * startup script for the active repo. The control is disabled while an
   * in-flight switch/action runs; a running turn does not block this because
   * the script only affects future worktree creates (no runtime rebuild).
   */
  async function handleSaveWorktreeStartup(script: string): Promise<boolean> {
    const cur = ref.current;
    if (
      worktreeSwitchBlocked() ||
      cur.worktreeSettings === null ||
      cur.worktreeSettingsSaving
    ) {
      return false;
    }
    update((s) => ({
      ...s,
      worktreeSettingsSaving: true,
      worktreeSettingsSaveError: null,
    }));
    try {
      const saved = await setWorktreeStartup(script);
      update((s) => ({
        ...s,
        worktreeSettings: saved,
        worktreeSettingsLoading: false,
        worktreeSettingsError: null,
        worktreeSettingsSaving: false,
        worktreeSettingsSaveError: null,
      }));
      pushToast(
        'success',
        saved.startup.trim().length > 0 ? 'Startup script saved.' : 'Startup script cleared.',
      );
      return true;
    } catch (reason) {
      update((s) => ({
        ...s,
        worktreeSettingsSaving: false,
        worktreeSettingsSaveError: describeError(reason),
      }));
      return false;
    }
  }

  /** T48: dismiss the inline last-startup-run report in Settings → Worktrees. */
  function dismissWorktreeStartupReport() {
    update((s) =>
      s.worktreeStartupReport === null ? s : { ...s, worktreeStartupReport: null },
    );
  }

  function requestRemoveWorktree(path: string) {
    const cur = ref.current;
    if (
      worktreeSwitchBlocked() ||
      cur.board.busy ||
      cur.pendingSessionId !== null ||
      cur.resyncing
    ) {
      return;
    }
    update((s) => ({
      ...s,
      worktreeConfirmPath: path,
      worktreeActionError: null,
      worktreeCreateError: null,
    }));
  }

  function cancelRemoveWorktree() {
    if (ref.current.worktreeBusy !== null) return;
    update((s) => ({ ...s, worktreeConfirmPath: null, worktreeActionError: null }));
  }

  async function confirmRemoveWorktree(path: string) {
    const cur = ref.current;
    if (
      worktreeSwitchBlocked() ||
      cur.board.busy ||
      cur.pendingSessionId !== null ||
      cur.resyncing
    ) {
      return;
    }
    const target = cur.worktrees?.worktrees.find((entry) => entry.path === path) ?? null;
    update((s) => ({ ...s, worktreeBusy: `remove:${path}`, worktreeActionError: null }));
    try {
      const list = await removeWorktree(path);
      update((s) => ({
        ...s,
        worktrees: list,
        worktreesLoading: false,
        worktreesError: null,
        worktreeBusy: null,
        worktreeActionError: null,
        worktreeConfirmPath: null,
      }));
      pushToast('success', `Removed worktree ${target?.name ?? worktreeNameFromPath(path)}.`);
    } catch (reason) {
      update((s) => ({
        ...s,
        worktreeBusy: null,
        worktreeActionError: describeError(reason),
      }));
    }
  }

  // --- Home / Search navigation (T5.1) ------------------------------------
  const backgroundLookups = useRef(new WeakSet<HTMLElement>());

  // Only the owner metadata crosses IPC. Never load a transcript, switch
  // runtimes, evict an existing tab, or change the current display here.
  async function openBackgroundTab(row: HomeSession, anchor: HTMLElement) {
    const before = ref.current;
    function ready(s: AppState) {
      return (s.view === 'home' || s.view === 'search') && s.view === before.view &&
        s.composerOwner === before.composerOwner && s.preferences.activeTabId === before.preferences.activeTabId &&
        s.preferences.interfaceLayout === before.preferences.interfaceLayout &&
        !s.sessionMenu && !s.tabSectionDialog && !sectionActionBlocked(s) &&
        !document.hidden && anchor.isConnected &&
        anchor.matches('button.session-result-row:enabled, button.home-quick-row:enabled');
    }
    if (!ready(before) || backgroundLookups.current.has(anchor)) return;
    const intent = backgroundPlan(before, row);
    if (typeof intent === 'string') {
      pushToast('info', intent);
      return;
    }
    backgroundLookups.current.add(anchor);
    const verified = await verifyBackground(intent, closedChatOwners);
    backgroundLookups.current.delete(anchor);
    const cur = ref.current;
    if (!ready(cur)) return;
    // Two gestures can resolve in either order. Append against the latest
    // strip after checking capacity, duplicates and ownership again.
    const plan = backgroundPlan(cur, row);
    if (!verified || typeof plan === 'string' || plan.tabId !== intent.tabId) {
      pushToast('info', verified && typeof plan === 'string' ? plan : unavailableBackground);
      return;
    }
    const newTab = { id: plan.tabId, sessionId: plan.id, lastUsedAt: Date.now() };
    const backgroundTabs = [...cur.backgroundTabs, plan];
    const owners = sectionOwnersFor({ ...cur, backgroundTabs });
    const openTabs = orderedSectionTabs([...cur.preferences.openTabs, newTab], cur.tabSections, owners);
    const latest = loadSessionState();
    if (latest.archived.includes(plan.id) || latest.hidden.includes(plan.id) ||
        !saveBackgroundTabs(cur.preferences, openTabs)) {
      pushToast('warning', 'Could not save the background tab.');
      return;
    }
    update((s) => ({ ...s, backgroundTabs, preferences: { ...s.preferences, openTabs } }));
    const owner = owners.get(plan.id);
    const folded = owner && sectionFor(cur.tabSections, owner)?.folded;
    pushToast('info', folded ? 'Opened in a collapsed tab section.' : 'Opened in a background tab.');
  }

  function archiveCurrent(cur: AppState, id: string) {
    const stored = readSessionState();
    if (!stored || stored.hidden.includes(id) || cur.sessionUi.hidden.includes(id) ||
        cur.pendingDelete?.hiddenIds.includes(id)) return false;
    const saved = new Set(stored.archived);
    return saved.has(id) && saved.size === cur.sessionUi.archived.length &&
      cur.sessionUi.archived.every((item) => saved.has(item));
  }

  function archivedOwner(cur: AppState, row: HomeSession) {
    if (!archiveCurrent(cur, row.id) || !quickScopeRows([row], {
      board: cur.board, source: cur.overview ?? undefined,
      loading: cur.overviewLoading, error: !!cur.overviewError, hidden: cur.sessionUi.hidden,
      archived: cur.sessionUi.archived, pending: cur.pendingDelete?.hiddenIds ?? [],
    }, true).length) return;
    const owner = closedOwner(cur, row.id);
    return owner?.workspace === row.workspace_path && owner.createdAt === row.created_at ? owner : undefined;
  }

  // Open the cross-workspace session from Home/Search: the host switches the
  // runtime to the session's project when needed and returns the ready
  // snapshot, so workspace, sessions, models and transcript land together.
  // Inspector stays closed, view goes to the workbench and every cross-project
  // list refreshes. Failures surface as a clean toast and refresh the lists so
  // stale rows disappear.
  async function handleOpenSession(
    sessionId: string,
    options: {
      fromMention?: boolean;
      link?: { owner: NonNullable<ReturnType<typeof closedOwner>> | undefined };
      restoreArchived?: boolean;
      fromHistory?: boolean;
      restoredTab?: ClosedTab;
      backgroundTab?: BackgroundTab;
      homeResult?: HomeSession;
      searchMatch?: { target: SearchTarget; current: () => boolean };
      projectResult?: { row: HomeSession; source: HomeOverview };
    } = {},
  ) {
    const fromMention = options.fromMention === true;
    const link = options.link;
    const mount = replyMount.current;
    const source = document.activeElement;
    const openingState = ref.current;
    const restored = options.restoredTab;
    let cur = openingState;
    const originOwner = cur.composerOwner;
    const origin = cur.board;
    if (
      cur.phase !== 'ready' ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      cur.workspaceBusy ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    if (cur.pendingDelete !== null && cur.pendingDelete.hiddenIds.includes(sessionId)) {
      // T44: a session link whose target was just deleted reports the same
      // clean "unavailable" toast as any other dead link.
      if (fromMention) pushToast('error', 'Session unavailable.');
      else pushToast('info', 'Session deleted.');
      return;
    }
    // T31: opening another workspace's thread must not leave a pending delete
    // pointing at the old workspace (delete_session is workspace-scoped), so
    // the undo window is committed before the runtime switches.
    if (cur.pendingDelete !== null) {
      await flushPendingDelete();
      cur = ref.current;
      if (cur.pendingSessionId !== null || cur.resyncing || cur.workspaceBusy) return;
    }
    const background = options.backgroundTab;
    const quick = options.homeResult;
    const search = options.searchMatch;
    if (search && (search.target.sessionId !== sessionId || !search.current())) return;
    const project = options.projectResult;
    const candidate = project?.row ?? quick;
    const restoring = !!project && options.restoreArchived === true;
    // A navigation history entry also uses the clean "unavailable" error.
    // Only an explicit transcript chip carries its displayed owner here.
    if (link && replyMount.current !== mount) return;
    if (link && (cur.composerOwner !== originOwner || !sameComposerOrigin(cur.board, origin) ||
        (cur !== openingState && !currentSessionLink(cur, sessionId, link.owner)))) {
      pushToast('error', 'Session unavailable.');
      return;
    }
    let expected = link ? link.owner : search ? search.target : restoring ? archivedOwner(cur, project.row)
      : candidate ? backgroundOwner(cur, candidate)
      : background ? backgroundOwner(cur, background) : restored && restoredOwner(cur, restored);
    const stored = project && readSessionState();
    if (project && (!expected || !stored || stored.archived.includes(sessionId) !== restoring || stored.hidden.includes(sessionId) ||
        project.row.id !== sessionId || cur.overview !== project.source ||
        cur.overview.workspace_path !== cur.board.workspacePath || cur.overviewLoading || cur.overviewError ||
        !cur.overview.projects.some((p) => p.path === project.row.workspace_path) ||
        previousHidden.current.includes(sessionId) || cur.board.busy || navigationLocked(cur) ||
        cur.composerOwner !== originOwner || !sameComposerOrigin(cur.board, origin))) {
      pushToast('info', 'The project or chat changed. Try again.');
      return;
    }
    if (quick && (!expected || cur.view !== 'home' || !sameComposerOrigin(cur.board, origin) ||
        cur.composerOwner !== originOwner || cur.overviewLoading || cur.overviewError ||
        cur.overview?.workspace_path !== cur.board.workspacePath || !cur.overview.sessions.includes(quick) ||
        quick.id !== sessionId || previousHidden.current.includes(sessionId) || sectionActionBlocked(cur))) {
      pushToast('info', 'The recent chats changed. Try again.');
      return;
    }
    if (background && (!expected || cur.composerOwner !== originOwner || background.id !== sessionId ||
        !cur.backgroundTabs.includes(background))) return;
    if (restored && (!expected || cur.composerOwner !== originOwner || restored.sessionId !== sessionId ||
        !cur.closedTabs.includes(restored))) return;
    if (options.fromHistory && (!sameComposerOrigin(cur.board, origin) || settingsActionLocked(cur) ||
        (sessionId !== cur.board.activeSessionId && historySwitchBlocked(cur)))) {
      pushToast('info', 'The chat or draft changed. Try again.');
      return;
    }
    flushPendingDeltas();
    // T56/T64: keep the running session's live view when switching away so a
    // mid-turn return shows the in-flight text. Same-workspace/same-model
    // targets reuse the current runtime; another model or another workspace
    // builds a display runtime while the running turn keeps streaming.
    captureHiddenRunningView();
    update((s) => ({
      ...s,
      pendingSessionId: sessionId,
      projectMenuAnchor: null,
      sessionMenu: null,
      worktreeMenuAnchor: null,
    }));
    const entryFocus = sessionEntryFocus(source);
    try {
      if (link && !expected) {
        // An older cross-project link can be outside the bounded Home list.
        // Resolve only that ID on activation and bind the open to the reply.
        expected = parseClosedOwners([sessionId], await closedChatOwners([sessionId]))?.get(sessionId);
        if (replyMount.current !== mount) return;
        const latest = ref.current;
        if (!expected || latest.pendingSessionId !== sessionId || latest.composerOwner !== originOwner ||
            !sameComposerOrigin(latest.board, origin) || !currentSessionLink(latest, sessionId, undefined) ||
            currentPermission(latest.board.permissions) || latest.questions.pending.length ||
            latest.secretRequests.pending.length) throw new Error('Session unavailable.');
      }
      const snapshot = await openSessionAnywhere(sessionId, expected && {
        expectedWorkspace: expected.workspace, expectedCreatedAt: expected.createdAt,
      });
      if (link && replyMount.current !== mount) return;
      if ((link || background || candidate || search) && expected && !matchesRestoredSnapshot(snapshot, sessionId, expected)) {
        throw new Error('This chat has moved or changed.');
      }
      if (restored && expected) {
        const latest = ref.current;
        if (latest.pendingSessionId !== sessionId) return;
        if (latest.composerOwner !== originOwner || !latest.closedTabs.includes(restored) ||
            restoredOwner(latest, restored)?.workspace !== expected.workspace ||
            currentPermission(latest.board.permissions) || latest.questions.pending.length ||
            latest.secretRequests.pending.length || historySwitchBlocked(latest)) {
          update((s) => ({ ...s, pendingSessionId: null }));
          pushToast('info', 'The chat or draft changed. Try again.');
          return;
        }
        if (!matchesRestoredSnapshot(snapshot, sessionId, expected)) {
          throw new Error('The closed chat has moved or changed.');
        }
      }
      lastResyncAtRef.current = Date.now();
      lastTurnCountRef.current = 0;
      lastSessionKeyRef.current = null;
      const sameSession =
        (snapshot.session?.id ?? null) === ref.current.board.activeSessionId;
      const nextDraft = sameSession
        ? ref.current.draft
        : draftForSession(snapshot.session?.id ?? null);
      const nextBoard = mergeHiddenRunningView(
        stateFromSnapshot(snapshot, undefined, { fresh: true }),
        snapshot.messages,
        snapshot.session?.id ?? null,
        snapshot.busy,
        snapshot.running_session_id ?? null,
      );
      // The native open has already switched workspaces. Keep its session
      // but discard the jump if the user changed the query while it loaded.
      const jump = search && ref.current.pendingSessionId === sessionId && search.current() &&
        snapshot.sessions.filter((row) => row.id === sessionId).length === 1 &&
        matchesSearchMessage(search.target, snapshot.messages) ? search.target : undefined;
      update((s) => ({
        ...s,
        board: nextBoard,
        draft: nextDraft,
        historyCursor: sameSession ? s.historyCursor : null,
        historyDraft: sameSession ? s.historyDraft : '',
        pendingSessionId: null,
        view: 'workbench',
        workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
        followLatest: true,
        showJump: false,
        searchInitialQuery: '',
        ...entryFocus(s, nextBoard.activeSessionId),
        projectMenuAnchor: null,
        sessionMenu: null,
        worktreeMenuAnchor: null,
      }));
      if (jump && ref.current.board === nextBoard && !ref.current.workspaceDock.expanded) openFind(jump);
      // Do not unarchive a missing session or a failed workspace switch.
      if (options.restoreArchived && snapshot.session?.id === sessionId) {
        handleUnarchiveSession(sessionId, restoring);
      }
      // T31: opening a cross-workspace session marks it read too.
      clearSessionUnread(sessionId);
      clearSessionUnread(snapshot.session?.id);
      void refreshProjects(true);
      void refreshComposerMenu(true);
      void refreshHomeOverview(true);
    } catch (reason) {
      const message = describeError(reason);
      if ((link && replyMount.current !== mount) || ((link || restored) && ref.current.pendingSessionId !== sessionId)) return;
      const changed = restored && message.includes('The closed chat has moved or changed.');
      // A session can be deleted by another client while its tab is closed.
      // Keep the history for a retry on other errors (e.g. a detached drive).
      const missing = message === `session \`${sessionId}\` was not found`;
      update((s) => ({
        ...s,
        pendingSessionId: null,
        closedTabs: missing ? excludeSessionTabs(s.closedTabs, new Set([sessionId]))
          : changed ? s.closedTabs.filter((tab) => tab.sessionId !== sessionId || !tab.restored)
          : s.closedTabs,
        navigation: missing
          ? pruneNavigation(s.navigation, s.preferences.openTabs, s.board.workspacePath, new Set([sessionId]))
          : s.navigation,
      }));
      if (isTransientSwitchError(message)) {
        // T64: only a concurrent lifecycle/display switch is refused this
        // way; show the host's clean message (also for session-link chips —
        // never "unavailable") and keep the running turn + displayed session.
        pushToast('info', message);
      } else if (options.fromHistory) {
        pushToast('error', changed ? 'This chat moved or changed. Removed from closed tabs.' :
          missing ? 'This chat was deleted. Removed from closed tabs.' :
          'Could not open the chat. You can try again from Recently closed.');
      } else if (fromMention) {
        // T44: clickable session links surface a clean message for deleted or
        // unreachable targets instead of the raw backend error.
        pushToast('error', 'Session unavailable.');
      } else {
        pushToast('error', `Could not open the session: ${message}`);
      }
      void refreshHomeOverview(true);
      void refreshProjects(true);
    }
  }

  function currentSessionLink(s: AppState, id: string, seen: ReturnType<typeof closedOwner>) {
    if (seen === null || normalizeSessionId(id) !== id || id === '00000000-0000-0000-0000-000000000000' ||
        s.view !== 'workbench' || isSessionHidden(s.sessionUi, id) || isSessionArchived(s.sessionUi, id) ||
        previousHidden.current.includes(id) || s.pendingDelete?.hiddenIds.includes(id)) return false;
    const now = closedOwner(s, id);
    return seen === undefined ? now === undefined :
      now?.workspace === seen.workspace && now.createdAt === seen.createdAt;
  }

  /**
   * T44: open a session from a clickable `@session:<uuid>` chip. Clicking the
   * thread already on screen is a no-op (no IPC reload); other targets reuse
   * the cross-workspace opener (pending-delete flush, busy/switch guards,
   * tabs/draft/read-state handling) and report `Session unavailable.` when the
   * target was deleted or its workspace is gone.
   */
  function openSessionLink(sessionId: string, owner: ReturnType<typeof closedOwner>, origin: number) {
    const cur = ref.current;
    if (origin !== cur.composerOwner) return;
    if (sessionId === cur.board.activeSessionId) {
      update((s) =>
        s.projectMenuAnchor === null && s.sessionMenu === null && s.worktreeMenuAnchor === null
          ? s
          : { ...s, projectMenuAnchor: null, sessionMenu: null, worktreeMenuAnchor: null },
      );
      return;
    }
    if (owner === null || !currentSessionLink(cur, sessionId, owner)) {
      pushToast('error', 'Session unavailable.');
      return;
    }
    void handleOpenSession(sessionId, { fromMention: true, link: { owner } });
  }

  function openSessionChipMenu(
    chip: SessionChipMenu,
    shown: ReturnType<typeof sessionMentionDirectory>,
    origin: number,
    tab: AppState['preferences']['activeTabId'],
  ) {
    const { id, turn, anchor, point } = chip;
    const owner = shown.owner(id);
    if (owner === null) return;
    const target = shown.get(id);
    const { activeSessionId, activeSession, workspacePath } = ref.current.board;
    const mount = replyMount.current;
    const sequence = ++chipMenuSequence.current;
    const menuId = 'session-chip-menu-' + sequence;

    // A generated token identifies the link. Its visible label alone isn't
    // sufficient: it can be truncated, duplicated or renamed in another tab.
    const current = () => {
      const s = ref.current;
      if (mount !== replyMount.current || chipMenuSequence.current !== sequence ||
          s.composerOwner !== origin || s.preferences.activeTabId !== tab ||
          s.board.workspacePath !== workspacePath || s.board.activeSessionId !== activeSessionId ||
          s.board.activeSession?.created_at !== activeSession?.created_at ||
          !workbenchInputAvailable(s) || s.workspaceDock.expanded ||
          !s.board.turns.includes(turn) || !chip.current() ||
          anchor.textContent !== sessionLinkLabel(id, target?.title) ||
          anchor.title !== sessionLinkTitle(id, target) || !currentSessionLink(s, id, owner)) return false;
      const saved = readSessionState();
      if (!saved || saved.hidden.includes(id) || saved.archived.includes(id)) return false;
      if (shown.sameSources(s.board, s.overview)) return true;
      const latest = sessionMentionDirectory(s.board, s.overview, s.board.activeSessionId,
        s.sessionUi.hidden, s.sessionUi.archived, s.pendingDelete?.hiddenIds ?? NO_SESSION_IDS);
      const now = latest.owner(id);
      return now !== null && now?.workspace === owner?.workspace && now?.createdAt === owner?.createdAt &&
        latest.get(id)?.title === target?.title;
    };
    if (!current()) return;

    const focused = (area?: HTMLTextAreaElement) => !getContextMenuRequest() &&
      document.activeElement === (area ?? anchor) && current();
    const activate = () => {
      // ContextMenu dismisses its request synchronously, before invoking the
      // item. Only its still-focused rendered instance may transfer focus.
      if (document.activeElement?.closest('[data-context-menu]')?.id !== menuId ||
          getContextMenuRequest() || !current()) return false;
      anchor.focus({ preventScroll: true });
      return focused();
    };
    const copy = async (value: string, message: string) => {
      if (!activate()) return;
      const copied = await copyToClipboard(value, focused, anchor);
      if (focused()) pushToast(copied ? 'success' : 'error', copied ? message : 'Could not copy to the clipboard.');
    };
    const items: ContextMenuItem[] = [];
    if (id !== activeSessionId) items.push({
      id: 'session-chip-open', label: 'Open session', icon: FolderOpen,
      onSelect: () => { if (activate()) openSessionLink(id, owner, origin); },
    });
    // An unresolved link may be opened explicitly via the existing native
    // owner check. Opening the menu itself never looks up an unfamiliar ID.
    if (owner && target) {
      items.push({
        id: 'session-chip-copy-id', label: 'Copy session ID', icon: Copy,
        onSelect: () => copy(id, 'Session ID copied.'),
      });
      const title = copyableSessionTitle(target.title);
      if (title) items.push({
        id: 'session-chip-copy-title', label: 'Copy session title', icon: Copy,
        onSelect: () => copy(title, 'Session title copied.'),
      });
    }
    if (items.length) showContextMenu({
      ...point, label: 'Session reference actions', menuId, testId: 'context-menu-session-chip',
      anchor, width: 220, estimatedHeight: 16 + 32 * items.length,
      restoreFocus: () => { if (current()) anchor.focus({ preventScroll: true }); },
      sections: [{ id: 'session-reference', items }],
    });
  }

  function handleOpenHome() {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure || isUpdateInFlight(cur.update.phase)) {
      return;
    }
    update((s) => ({
      ...s,
      view: 'home',
      projectMenuAnchor: null,
      sessionMenu: null,
      searchInitialQuery: '',
    }));
    void refreshHomeOverview(true);
  }

  function handleOpenSearch(query = '', workspace = '') {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure || isUpdateInFlight(cur.update.phase)) {
      return;
    }
    update((s) => ({
      ...s,
      view: 'search',
      projectMenuAnchor: null,
      sessionMenu: null,
      searchInitialQuery: query,
      searchInitialWorkspace: workspace,
      searchFocusSignal: s.searchFocusSignal + 1,
    }));
    void refreshHomeOverview(true);
  }

  /** mod+b: Home from anywhere; from Home it returns to the workbench. */
  function toggleHomeView() {
    if (ref.current.view === 'home') {
      handleOpenWorkbench();
      return;
    }
    handleOpenHome();
  }

  // Keep the original focus anchor while moving between picker scopes.
  function switchPalette(mode: PaletteMode) {
    update((s) => ({ ...s, paletteMode: mode }));
    if (mode !== 'commands' && mode !== 'projects' && mode !== 'workers') void refreshHomeOverview(true);
    if (mode === 'quick' || mode === 'projects') void refreshProjects(true);
  }

  function openPalette(mode: PaletteMode = 'all', anchor?: HTMLElement) {
    const cur = ref.current;
    if (
      cur.fast?.status === 'confirming' ||
      cur.workspaceStats !== null ||
      cur.usageSession !== null ||
      cur.diagnostics !== null ||
      cur.artifactLibrary !== null ||
      cur.workerActivity !== null ||
      cur.sessionJobs !== null ||
      cur.phase !== 'ready' ||
      cur.setupReconfigure ||
      cur.secretRequests.pending.length > 0 ||
      cur.questions.pending.length > 0 ||
      cur.workspaceBusy ||
      cur.paletteOpen ||
      cur.modelPickerOpen ||
      cur.renameOpen ||
      cur.deleteTarget !== null ||
      cur.moveTarget !== null ||
      cur.workspaceOpen ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase) ||
      currentPermission(cur.board.permissions) !== null
    ) {
      return;
    }
    const active = anchor ?? document.activeElement;
    paletteReturnFocusRef.current =
      active instanceof HTMLElement && active !== document.body ? active : null;
    update((s) => ({
      ...s,
      paletteOpen: true,
      paletteReference: isTauri() && attachReferenceRef.current && primaryComposerAvailable(cur)
        ? { anchor: paletteReturnFocusRef.current, phase: 'menu' } : undefined,
      chatWindowOrigin: isTauri() ? chatWindowTarget(cur) : null,
      projectMenuAnchor: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
      sessionMenu: null,
    }));
    switchPalette(mode);
  }

  const showClosedSearch = useCallback((anchor?: HTMLElement) => {
    const cur = ref.current;
    if (navigationLocked(cur) || cur.fileViewerOpen || cur.quickOpenOpen || cur.rewindTarget ||
        cur.mcpPickerOpen || cur.messageNavSession || cur.findOpen) return;
    openPalette('closed', anchor);
  }, []);

  /** Close the palette; restore the remembered focus on dismiss (not on run). */
  function closePalette(restoreFocus = true) {
    if (!ref.current.paletteOpen) return;
    const anchor = paletteReturnFocusRef.current;
    paletteReturnFocusRef.current = null;
    update((s) => ({ ...s, paletteOpen: false }));
    if (restoreFocus && anchor) {
      deferShellFocus(anchor, () => {
        if (anchor.isConnected && !anchor.closest('[inert]')) anchor.focus();
      });
    }
  }

  /**
   * Open the searchable model picker dialog from any view (`/model`, palette,
   * mod+k / mod+', or the composer model button). The dialog is rendered at
   * App level, so switching to the workbench and opening it happen together
   * (no post-mount timing dance) and the previous focus is remembered so
   * dismiss/select can restore it.
   */
  // --- T17: find, Quick Open, read-only file viewer -------------------------

  // The frame lets React remove inert before returning focus. During that
  // frame a selection, a new target, a navigation or another overlay wins.
  function shellFocusGuard(anchor: HTMLElement | null) {
    const ticket = ++focusReturnTicket.current;
    const { composerOwner, view, focusSignal, fileViewerOpen, fileViewerPath } = ref.current;
    return () => {
      const cur = ref.current;
      if (ticket !== focusReturnTicket.current || cur.composerOwner !== composerOwner ||
          cur.view !== view || cur.focusSignal !== focusSignal || cur.fileViewerOpen !== fileViewerOpen ||
          cur.fileViewerPath !== fileViewerPath || displayTransitionLocked(cur) || cur.findOpen ||
          cur.quickOpenOpen || cur.paletteOpen || cur.modelPickerOpen || cur.questions.pending.length ||
          cur.secretRequests.pending.length || cur.secretEditor || document.hidden) return false;
      const active = document.activeElement;
      if ((active && active !== document.body && active !== document.documentElement) ||
          document.getSelection()?.isCollapsed === false || document.querySelector('[data-context-menu]')) return false;
      // Quick Open can be nested in the file viewer. Only its viewer control
      // can receive that return, and only while the viewer is interactive.
      if (fileViewerOpen) return !!anchor?.isConnected && !!anchor.closest('.file-viewer-layer:not([inert])');
      return !document.querySelector('[aria-modal="true"]');
    };
  }

  function deferShellFocus(anchor: HTMLElement | null, restore: () => void) {
    const allowed = shellFocusGuard(anchor);
    requestAnimationFrame(() => {
      if (allowed()) restore();
    });
  }

  /** Restore focus to a remembered element, falling back to the composer. */
  function restoreShellFocus(anchor: HTMLElement | null, ownsReturn?: () => boolean) {
    deferShellFocus(anchor, () => {
      if (ownsReturn && !ownsReturn()) return;
      if (anchor && anchor.isConnected && !anchor.closest('[inert]')) {
        anchor.focus();
        return;
      }
      const fallback = document.querySelector<HTMLElement>(
        '.composer textarea, .composer-input, .workbench-scroll',
      );
      fallback?.focus();
    });
  }

  // --- T22 tabs & interface layout -----------------------------------------

  function clearTabSelection() {
    update((s) => s.tabSelection ? { ...s, tabSelection: null } : s);
  }

  function sectionScope(s: AppState, workspace: string): SectionScope {
    const local = normalizeProjectPath(s.board.workspacePath) === workspace;
    return {
      workspace, sections: s.tabSections, tabs: s.preferences.openTabs, owners: sectionOwnersFor(s),
      versions: sectionVersions(workspace, local ? s.board.sessions : [], local ? s.board.activeSession : null,
        s.overview?.sessions ?? [], [...s.sessionUi.hidden, ...s.sessionUi.archived]),
    };
  }

  // Only direct user edits go into history. Pinning, moving or deleting a
  // chat can also change membership and must invalidate the affected stack.
  function storeSections(next: TabSection[], workspace?: string) {
    const cur = ref.current;
    if (next === cur.tabSections) return;
    const scope = workspace ? sectionScope(cur, workspace) : null;
    const tabs = scope ? orderedSectionTabs(scope.tabs, next, scope.owners) : cur.preferences.openTabs;
    const saved = scope ? saveSectionLayout(scope, next, tabs, cur.preferences.activeTabId)
      : saveTabSections(cur.tabSections, next);
    if (saved !== 'ok') {
      sectionWriteFailure(saved);
      return;
    }
    const token = scope ? sectionHistory.record(scope, next, tabs) : undefined;
    archiveHistory.section(token);
    if (!scope) sectionHistory.invalidate(cur.tabSections, next);
    applySections(next, tabs);
    return token;
  }

  function applySections(sections: TabSection[], tabs: OpenTab[]) {
    update((s) => ({
      ...s, tabSections: sections, tabSelection: null, tabSectionDialog: null,
      preferences: s.preferences.openTabs === tabs ? s.preferences : { ...s.preferences, openTabs: tabs },
    }));
  }

  function receiveSections(sections: TabSection[]) {
    sectionHistory.invalidate(ref.current.tabSections, sections);
    update((s) => ({ ...s, tabSections: sections, tabSelection: null, tabSectionDialog: null }));
  }

  function sectionWriteFailure(saved: 'full' | 'stale' | 'tabs-changed') {
    if (saved === 'full') {
      pushToast('warning', 'Could not save tab sections. Your previous sections are unchanged.');
    } else {
      if (saved === 'stale') receiveSections(loadTabSections());
      pushToast('info', saved === 'stale' ? 'Sections changed in another window. Try again.'
        : 'The tab order changed in another window. Reopen this project to refresh it.');
    }
  }

  function sectionOffer(s: AppState, workspace: string, direction: SectionDirection) {
    const token = sectionHistory.latest(workspace, direction);
    if (!token || s.tabSectionDialog || s.tabSelection || sectionActionBlocked(s) ||
        s.sessionMenu || s.projectMenuAnchor || s.worktreeMenuAnchor ||
        !sectionHistory.plan(sectionScope(s, workspace), direction)) return;
    return { workspace, direction, token, owner: s.composerOwner };
  }

  function replaySections(offer: ReturnType<typeof sectionOffer>, anchor?: HTMLElement | null) {
    if (!offer) return;
    const { workspace, direction, token, owner } = offer;
    const cur = ref.current;
    if (sectionToast.current?.token === token) {
      dismissToast(sectionToast.current.id);
      sectionToast.current = null;
    }
    const scope = sectionScope(cur, workspace);
    const action = owner === cur.composerOwner && !cur.tabSectionDialog && !cur.tabSelection &&
      !sectionActionBlocked(cur) && sectionHistory.plan(scope, direction);
    if (!action || action.step.token !== token) {
      pushToast('info', 'The workspace or sections changed. Try again.');
      return;
    }
    const saved = saveSectionLayout(scope, action.sections, action.tabs, cur.preferences.activeTabId);
    if (saved !== 'ok') return sectionWriteFailure(saved);
    sectionHistory.accept(scope, action);
    archiveHistory.section(sectionHistory.latest(workspace, direction === 'undo' ? 'redo' : 'undo'));
    applySections(action.sections, action.tabs);
    pushToast('info', direction === 'undo' ? 'Tab section change undone.' : 'Tab section change redone.');
    // Regrouping can remount the focused tab. Resolve its exact view ID.
    const tab = anchor?.closest<HTMLElement>('[data-tab-id]')?.dataset.tabId;
    if (!anchor) return;
    requestAnimationFrame(() => {
      const latest = ref.current;
      if (latest.composerOwner !== owner || latest.tabSections !== action.sections ||
          sectionActionBlocked(latest) || document.activeElement !== document.body) return;
      const views = [...document.querySelectorAll<HTMLElement>('[role=tab][data-tab-id]')];
      const target = anchor.isConnected ? anchor : views.find((el) => el.dataset.tabId === tab) ??
        views.find((el) => el.dataset.tabId === latest.preferences.activeTabId);
      target?.focus({ preventScroll: true });
    });
  }

  function sectionHistoryItems(s: AppState, workspace: string, anchor: HTMLElement): ContextMenuItem[] {
    const items: ContextMenuItem[] = [];
    for (const direction of ['undo', 'redo'] as const) {
      const offer = sectionOffer(s, workspace, direction);
      if (!offer) continue;
      const undo = direction === 'undo';
      items.push({
        id: direction + '-tab-section', label: (undo ? 'Undo' : 'Redo') + ' tab section change',
        icon: undo ? Undo2 : Redo2, restoreFocusOnSelect: true,
        shortcut: IS_MAC_PLATFORM ? (undo ? '⌘Z' : '⇧⌘Z') : (undo ? 'Ctrl+Z' : 'Ctrl+Shift+Z'),
        onSelect: () => { if (anchor.isConnected) replaySections(offer, anchor); },
      });
    }
    return items;
  }

  function changeSection(section: TabSection, edit: SectionEdit) {
    const cur = ref.current;
    if (cur.tabSectionDialog || sectionActionBlocked(cur) || !cur.tabSections.includes(section)) return;
    const token = storeSections(editTabSections(cur.tabSections, edit), section.workspace);
    if (edit.kind !== 'remove') return;
    const offer = token && sectionOffer(ref.current, section.workspace, 'undo');
    if (!offer) return;
    if (sectionToast.current) dismissToast(sectionToast.current.id);
    const id = pushToast('info', 'Section removed. Chats kept.', {
      action: { label: 'Undo', onClick: () => replaySections(offer) },
    });
    sectionToast.current = { token: offer.token, id };
  }

  // An action on highlighted chats addresses the selection. Never mix it
  // with the single session menu's destructive commands.
  function selectedChatActions(selection: TabSelection, anchor: HTMLElement): ContextMenuItem[] {
    const current = () => ref.current.tabSelection === selection && anchor.isConnected;
    const items: ContextMenuItem[] = [{
      id: 'organize', label: 'Organize ' + selection.ids.length + ' chats…', icon: FolderPlus,
      onSelect: () => { if (current()) organizeTabs(selection, anchor); },
    }];
    if (selection.surface === 'tabs') {
      items.push({ id: 'close-selected', label: 'Close selected tabs', icon: X,
        onSelect: () => { if (current()) void closeSelectedTabs(selection); } });
    }
    items.push({ id: 'clear-selection', label: 'Clear selection',
      onSelect: () => { if (current()) clearTabSelection(); } });
    return items;
  }

  function organizeLabel(s: AppState, workspace: string) {
    return s.tabSections.some((section) => section.workspace === workspace)
      ? 'Organize in section…' : 'New section…';
  }

  function organizeTabs(target: Pick<TabSelection, 'workspace' | 'ids'>, anchor: HTMLElement) {
    const s = ref.current;
    if (sectionActionBlocked(s) || s.tabSectionDialog || !currentSectionSelection(s, target)) return;
    const owners = sectionOwnersFor(s);
    const tabs = s.preferences.openTabs;
    const first = tabs.findIndex((tab) => target.ids.includes(tab.sessionId));
    let before: string | undefined;
    if (first !== -1) {
      for (const tab of tabs.slice(first)) {
        const row = owners.get(tab.sessionId);
        if (!row || row.workspace !== target.workspace) continue;
        const section = sectionFor(s.tabSections, row);
        if (section && !section.members.some((id) => target.ids.includes(id))) {
          before = section.id;
          break;
        }
      }
    }
    const dialog = { ...target, before, sections: s.tabSections, anchor };
    update((previous) => ({ ...previous, tabSelection: null, tabSectionDialog: dialog }));
  }

  function finishTabSectionDialog(dialog: TabSectionTarget | null, edit?: SectionEdit) {
    const cur = ref.current;
    if (!dialog || cur.tabSectionDialog !== dialog) return;
    update((s) => ({ ...s, tabSectionDialog: null }));
    if (edit && !sectionActionBlocked(cur) && cur.tabSections === dialog.sections &&
        (dialog.rename ? dialog.sections.includes(dialog.rename) : currentSectionSelection(cur, dialog))) {
      storeSections(editTabSections(dialog.sections, edit), dialog.workspace);
    }
    requestAnimationFrame(() => {
      const s = ref.current;
      if (s.composerOwner !== cur.composerOwner || s.tabSectionDialog || sectionActionBlocked(s) ||
          document.activeElement !== document.body) return;
      if (dialog.anchor.isConnected) dialog.anchor.focus({ preventScroll: true });
      else composerFallback()?.focus({ preventScroll: true });
    });
  }

  function showTabSectionMenu(section: TabSection, surface: SectionSurface, anchor: HTMLElement, at: ContextMenuPoint) {
    const cur = ref.current;
    if (!cur.tabSections.includes(section) || sectionActionBlocked(cur) || cur.tabSectionDialog) return;
    const folded = surface === 'tabs' ? section.folded : section.recentFolded;
    const local = cur.tabSections.filter((s) => s.workspace === section.workspace);
    const index = local.indexOf(section);
    const id = section.id;
    const rename = () => {
      const s = ref.current;
      if (s.composerOwner !== cur.composerOwner || s.tabSections !== cur.tabSections ||
          s.tabSectionDialog || sectionActionBlocked(s)) return;
      const target = { rename: section, workspace: section.workspace, ids: [], anchor, sections: s.tabSections };
      update((prev) => ({ ...prev, tabSelection: null, tabSectionDialog: target }));
    };
    const history = sectionHistoryItems(cur, section.workspace, anchor);
    showContextMenu({
      ...at, anchor, label: 'Section actions for ' + section.name, header: { title: section.name },
      menuId: 'tab-section-menu', width: history.length ? 308 : 232, estimatedHeight: 250 + 36 * history.length,
      sections: [
        { id: 'section', items: [
          { id: 'rename', label: 'Rename section…', icon: Pencil, onSelect: rename },
          { id: 'toggle', label: folded ? 'Expand section' : 'Collapse section', restoreFocusOnSelect: true,
            onSelect: () => changeSection(section, { kind: 'fold', section: id, surface }) },
        ] },
        { id: 'order', items: [
          { id: 'earlier', label: 'Move section earlier', icon: ArrowLeft, enabled: index > 0,
            onSelect: () => changeSection(section, { kind: 'move', section: id, delta: -1 }) },
          { id: 'later', label: 'Move section later', icon: ArrowRight, enabled: index < local.length - 1,
            onSelect: () => changeSection(section, { kind: 'move', section: id, delta: 1 }) },
        ] },
        ...(history.length ? [{ id: 'history', items: history }] : []),
        { id: 'remove', items: [
          { id: 'remove', label: 'Remove section', description: 'Keep all chats and tabs',
            onSelect: () => changeSection(section, { kind: 'remove', section: id }) },
        ] },
      ],
    });
  }

  function visibleSessionTabs(
    s: AppState, indexed?: ReturnType<typeof sectionOwnersFor>, busy?: ReadonlySet<string>,
  ) {
    const { openTabs, activeTabId } = s.preferences;
    if (!s.tabSections.length || s.preferences.interfaceLayout === 'inbox') return openTabs;
    const owners = indexed ?? sectionOwnersFor(s);
    const running = busy ?? runningSessionIdsForTabs(s.board);
    return orderedSectionTabs(openTabs, s.tabSections, owners).filter((tab) => {
      const target = owners.get(tab.sessionId);
      return !target || !sectionFor(s.tabSections, target)?.folded || tab.id === activeTabId ||
        running.has(tab.sessionId);
    });
  }

  async function closeSelectedTabs(selection: TabSelection) {
    const cur = ref.current;
    if (cur.tabSelection !== selection || !currentSectionSelection(cur, selection) ||
        sectionActionBlocked(cur) || cur.tabSectionDialog) return;
    const { openTabs, activeTabId } = cur.preferences;
    const closing = openTabs.filter((tab) => selection.ids.includes(tab.sessionId));
    if (!closing.length) return;
    const ids = new Set(closing.map((tab) => tab.id));
    const active = closing.find((tab) => tab.id === activeTabId);
    if (active) {
      const blocked = sessionCloseBlocked(cur);
      if (blocked) {
        pushToast('info', blocked);
        return;
      }
    }
    clearTabSelection();
    if (closing.length === openTabs.length) {
      closeAllTabsAction();
      return;
    }
    if (active) {
      const position = openTabs.indexOf(active);
      const next = [...openTabs.slice(position + 1), ...openTabs.slice(0, position).reverse()]
        .find((tab) => !ids.has(tab.id));
      if (!next) return;
      await activateTabRecord(next.id);
      const after = ref.current;
      if (after.board.activeSessionId !== next.sessionId || after.preferences.activeTabId !== next.id ||
          !closing.every((old) => after.preferences.openTabs.some((tab) =>
            tab.id === old.id && tab.sessionId === old.sessionId))) return;
    }
    // The navigation succeeded. Reuse the original records and leave every
    // live turn and draft alone. Reopen restores the active tab first.
    updatePreferences({ openTabs: ref.current.preferences.openTabs.filter((tab) => !ids.has(tab.id)) });
    rememberClosed(active ? [...closing.filter((tab) => tab !== active), active] : closing, cur);
  }

  function tabRenameSession(s: AppState, tab: OpenTab) {
    if (!workbenchInputAvailable(s) || selectionTransition(s) || s.tabSelection || s.renameBusy ||
        s.board.busy || s.board.cancelling || runningSessionIdsForTabs(s.board).has(tab.sessionId) ||
        s.pendingDelete?.hiddenIds.includes(tab.sessionId) || s.sessionUi.hidden.includes(tab.sessionId) ||
        s.sessionUi.archived.includes(tab.sessionId) || historySwitchBlocked(s) ||
        document.querySelector('[data-source-editor], [data-review-comment-input], .followup-queue-edit-input')) return;
    const session = s.board.activeSession?.id === tab.sessionId ? s.board.activeSession :
      s.board.sessions.find((row) => row.id === tab.sessionId);
    if (session?.parent_id === null && closedOwner(s, tab.sessionId)?.workspace === s.board.workspacePath) return session;
  }

  function prepareTabRename(tabId: string): TabRenameAction | null {
    const before = ref.current;
    const tab = before.preferences.openTabs.find((row) => row.id === tabId);
    const origin = tab && tabRenameSession(before, tab);
    if (!tab || !origin) return null;
    const matches = (s: AppState) => {
      const session = tabRenameSession(s, tab);
      return session?.created_at === origin.created_at && session.title === origin.title &&
        s.board.workspacePath === before.board.workspacePath &&
        s.preferences.interfaceLayout === before.preferences.interfaceLayout;
    };
    const expectedOwner = before.composerOwner + (before.board.activeSessionId === tab.sessionId ? 0 : 1);
    let selected = false;
    return {
      activate: async (mayFocus) => {
        const s = ref.current;
        if (s.composerOwner !== before.composerOwner || s.preferences.openTabs !== before.preferences.openTabs ||
            !matches(s)) return;
        selected = true;
        await activateTabRecord(tabId, mayFocus);
      },
      rename: () => {
        const s = ref.current;
        if (!selected || !windowFocusedRef.current || s.composerOwner !== expectedOwner ||
            s.preferences.activeTabId !== tabId || s.board.activeSessionId !== tab.sessionId ||
            !s.preferences.openTabs.some((row) => row.id === tabId && row.sessionId === tab.sessionId) ||
            !matches(s) || !renameTarget(s)) return;
        handleOpenRename();
      },
    };
  }

  function prepareTabMove(tabId: string): TabGesture | null {
    const before = ref.current;
    const { openTabs, activeTabId, interfaceLayout } = before.preferences;
    if (before.tabSectionDialog || sectionActionBlocked(before) || interfaceLayout === 'inbox') return null;
    const owners = before === state ? tabOwners : sectionOwnersFor(before);
    if (orderedSectionTabs(openTabs, before.tabSections, owners) !== openTabs) return null;
    const move = planTabMove(openTabs, owners, before.tabSections, before.tabSelection, tabId);
    if (!move) return null;
    // The strip can outlive a project transition or a disappearing chat.
    // Reject stale gestures and context menus before touching preferences.
    const current = () => {
      const s = ref.current;
      return !sectionActionBlocked(s) && !s.tabSectionDialog &&
        s.composerOwner === before.composerOwner && s.view === before.view &&
        s.preferences.openTabs === openTabs && s.preferences.activeTabId === activeTabId &&
        s.preferences.interfaceLayout === interfaceLayout && s.tabSelection === before.tabSelection &&
        s.tabSections === before.tabSections && s.sessionUi.pinned === before.sessionUi.pinned &&
        s.pendingDelete === before.pendingDelete && s.board.workspacePath === before.board.workspacePath &&
        s.board.sessions === before.board.sessions && s.overview?.sessions === before.overview?.sessions &&
        s.board.activeSession?.parent_id === before.board.activeSession?.parent_id;
    };
    return {
      move, current,
      commit(drop) {
        if (!current()) return;
        const ordered = applyTabMove(openTabs, move, drop);
        if (ordered !== openTabs && !updatePreferences({ openTabs: ordered }, true)) {
          pushToast('warning', 'Could not save the tab order. Try again.');
        }
      },
    };
  }

  function moveTabMenuItems(tabId: string, anchor: HTMLElement): ContextMenuItem[] {
    const gesture = prepareTabMove(tabId);
    if (!gesture) return [];
    const subject = gesture.move.moving.length > 1 ? 'selected tabs' : 'tab';
    return ([-1, 1] as const).map((delta) => {
      const drop = adjacentTabDrop(gesture.move, delta);
      const direction = delta < 0 ? 'left' : 'right';
      return {
        id: 'move-tab-' + direction, label: 'Move ' + subject + ' ' + direction,
        icon: delta < 0 ? ArrowLeft : ArrowRight, enabled: !!drop, restoreFocusOnSelect: true,
        onSelect: () => { if (drop && anchor.isConnected) gesture.commit(drop); },
      };
    });
  }

  function sectionMenuItems(cur: AppState, tab: OpenTab, anchor: HTMLElement): ContextMenuItem[] {
    const sessionId = tab.sessionId;
    const owner = sectionOwnersFor(cur).get(sessionId);
    if (!owner || sectionActionBlocked(cur) || cur.tabSectionDialog) return [];
    const target = { workspace: owner.workspace, ids: [sessionId] };
    const selection = cur.tabSelection;
    if (selection?.surface === 'tabs' && selection.workspace === owner.workspace &&
        selection.ids.length > 1 && selection.ids.includes(sessionId)) {
      return selectedChatActions(selection, anchor);
    }
    const current = () => {
      const s = ref.current;
      return !sectionActionBlocked(s) && !s.tabSectionDialog && s.composerOwner === cur.composerOwner &&
        s.tabSections === cur.tabSections && s.tabSelection === selection &&
        s.preferences.openTabs.some((item) => item.id === tab.id && item.sessionId === sessionId);
    };
    const items: ContextMenuItem[] = [{
      id: 'organize', label: organizeLabel(cur, target.workspace), icon: FolderPlus,
      description: (IS_MAC_PLATFORM ? '⌘' : 'Ctrl') + '-click or Shift-click to select chats',
      onSelect: () => { if (current()) organizeTabs(target, anchor); },
    }];
    const section = sectionFor(cur.tabSections, owner);
    if (section) {
      const index = section.members.indexOf(sessionId);
      if (section.members.length > 1) {
        for (const delta of [-1, 1] as const) {
          items.push({
            id: delta < 0 ? 'earlier' : 'later', label: delta < 0 ? 'Move earlier in section' : 'Move later in section',
            icon: delta < 0 ? ArrowLeft : ArrowRight, enabled: !!section.members[index + delta],
            onSelect: () => {
              if (current()) changeSection(section, { kind: 'move', section: section.id, member: sessionId, delta });
            },
          });
        }
      }
      items.push({
        id: 'ungroup', label: 'Remove from section',
        onSelect: () => {
          if (current()) changeSection(section, { kind: 'ungroup', workspace: target.workspace, ids: [sessionId] });
        },
      });
    }
    return [...items, ...sectionHistoryItems(cur, target.workspace, anchor)];
  }

  /**
   * T73: protection context for every auto-managed tab operation — pinned
   * sessions and every running session (single T56/T64 id and/or the T70
   * `runningSessionIds` list) are never LRU-evicted.
   */
  function tabAutoOptions(cur: AppState = ref.current): AutoTabOptions {
    return {
      pinnedSessionIds: cur.sessionUi.pinned,
      runningSessionIds: runningSessionIdsForTabs(cur.board),
    };
  }

  /** T73: ensure the active session has a tab (reselecting an already-active
   *  session, or after its last tab was closed while the thread stays shown). */
  function ensureTabForSession(sessionId: string) {
    const cur = ref.current;
    const prefs = cur.preferences;
    const next = syncTabsWithSession(
      prefs.openTabs,
      prefs.activeTabId,
      sessionId,
      tabAutoOptions(cur),
    );
    if (next.tabs !== prefs.openTabs || next.activeTabId !== prefs.activeTabId) {
      updatePreferences({ openTabs: next.tabs, activeTabId: next.activeTabId });
    }
  }

  const checkedSnoozes = useRef(new WeakSet<SnoozedTab>());
  const snoozeToasts = useRef(new Map<SnoozedTab, number>());
  useEffect(() => {
    for (const [receipt, id] of snoozeToasts.current) {
      if (state.preferences.snoozedTabs.includes(receipt)) continue;
      snoozeToasts.current.delete(receipt);
      if (ref.current.toasts.some((toast) => toast.id === id)) dismissToast(id);
    }
  }, [state.preferences.snoozedTabs]);

  function showSnoozedTabs(anchor: HTMLElement | null) {
    const cur = ref.current;
    if (!cur.preferences.snoozeTabs || !cur.preferences.snoozedTabs.length ||
        sectionActionBlocked(cur) || cur.tabSectionDialog) return;
    update((s) => ({ ...s, snoozeDialog: { target: null, anchor } }));
  }

  function openSnoozeTab(target: SnoozeTarget, anchor: HTMLElement) {
    const cur = ref.current;
    const reason = target.active && sessionCloseBlocked(cur);
    if (reason || !cur.closedMetadataReady || cur.preferences.snoozedTabs.length >= MAX_SNOOZED) {
      pushToast('info', reason || (!cur.closedMetadataReady
        ? 'Wait for chat details to load.' : 'Return or cancel a snoozed tab first.'));
      return;
    }
    update((s) => ({ ...s, snoozeDialog: { target, anchor } }));
  }

  function dismissSnooze(dialog: AppState['snoozeDialog'], restore = true) {
    if (!dialog || ref.current.snoozeDialog !== dialog) return;
    update((s) => ({ ...s, snoozeDialog: null }));
    if (restore) restoreShellFocus(dialog.anchor);
  }

  async function chooseSnooze(dialog: AppState['snoozeDialog'], choice: SnoozeChoice) {
    const before = ref.current;
    if (!dialog || before.snoozeDialog !== dialog) return;
    if ('tab' in choice) {
      if (dialog.target || !before.preferences.snoozedTabs.includes(choice.tab)) return;
      if (choice.cancel) {
        const snoozedTabs = before.preferences.snoozedTabs.filter((tab) => tab !== choice.tab);
        if (!updatePreferences({ snoozedTabs }, true)) pushToast('warning', 'Could not cancel this return.');
      } else {
        await returnSnoozedTab(() => ref.current.snoozeDialog === dialog, choice.tab);
      }
      dismissSnooze(dialog);
      return;
    }
    const target = dialog.target;
    if (!target || !sameSnoozeTarget(before, target)) return;
    const { tab, owner, active, next } = target;
    const verified = (await verifySnoozeOwners([tab], closedChatOwners))?.get(tab.sessionId);
    const checked = ref.current;
    if (checked.snoozeDialog !== dialog) return;
    dismissSnooze(dialog, false);
    if (!verified || document.hidden || !document.hasFocus() ||
        verified.workspace !== owner.workspace || verified.createdAt !== owner.createdAt ||
        !sameSnoozeTarget(checked, target) || (active && sessionCloseBlocked(ref.current))) {
      pushToast('warning', 'Could not verify this chat. The tab stayed open.');
      return;
    }
    const { openTabs, snoozedTabs } = checked.preferences;
    if (active && next && next.sessionId !== tab.sessionId) {
      await handleSelectSession(next.sessionId, { localOnly: true });
    }
    const cur = ref.current;
    const current = closedOwner(cur, tab.sessionId);
    const now = Date.now();
    const receipt: SnoozedTab = {
      id: tab.id, sessionId: tab.sessionId, workspaceId: verified.workspaceId, createdAt: owner.createdAt,
      closedAt: now, wakeAt: snoozeUntil(choice.duration, now), index: openTabs.indexOf(tab),
    };
    if (sectionActionBlocked(cur) || !cur.preferences.snoozeTabs || cur.preferences.snoozedTabs !== snoozedTabs ||
        snoozedTabs.length >= MAX_SNOOZED || cur.board.workspacePath !== checked.board.workspacePath ||
        current?.workspace !== owner.workspace || current.createdAt !== owner.createdAt ||
        (active && next && cur.board.activeSessionId !== next.sessionId) ||
        cur.preferences.openTabs.length !== openTabs.length ||
        openTabs.some((entry, i) => entry.id !== cur.preferences.openTabs[i]?.id ||
          entry.sessionId !== cur.preferences.openTabs[i]?.sessionId)) {
      pushToast('info', 'The chat changed. The tab was not snoozed.');
      return;
    }
    const remaining = cur.preferences.openTabs.filter((entry) => entry.id !== tab.id);
    const prefs = { ...cur.preferences, openTabs: remaining };
    if (!retainSnooze({ ...cur, preferences: prefs }, receipt, now) || !updatePreferences({
      openTabs: remaining,
      activeTabId: active ? next?.id ?? null : cur.preferences.activeTabId,
      snoozedTabs: [...snoozedTabs, receipt].sort((a, b) => a.wakeAt - b.wakeAt),
    }, true)) {
      pushToast('warning', 'Could not save the return time. The tab stayed open.');
      return;
    }
    checkedSnoozes.current.add(receipt);
    update((s) => ({ ...s, closedTabs: s.closedTabs.filter((entry) => entry.id !== tab.id) }));
    if (active && !next) showHomeAfterLastTab();
    const toast = pushToast('info', 'Tab snoozed until ' + returnTime(receipt.wakeAt) + '.', {
      action: { label: 'Undo snooze', onClick: () => {
        dismissToast(toast);
        void returnSnoozedTab(() => !settingsActionLocked(ref.current), receipt);
      } },
    });
    snoozeToasts.current.set(receipt, toast);
  }

  async function returnSnoozedTab(current: () => boolean, chosen?: SnoozedTab) {
    const before = ref.current;
    const queue = before.preferences.snoozedTabs;
    if (before.pendingDelete || !current() || !before.preferences.snoozeTabs || !before.closedMetadataReady ||
        (chosen && !queue.includes(chosen))) return;
    const now = Date.now();
    const candidates = (chosen ? [chosen] : queue).filter((tab) => retainSnooze(before, tab, now));
    const owners = candidates.length ? await verifySnoozeOwners(candidates, closedChatOwners) : new Map<string, never>();
    const cur = ref.current;
    // Re-read capacity and visibility. A superseded queue or a different
    // workspace invalidates the entire answer, even after switching back.
    if (!current() || !cur.preferences.snoozeTabs || cur.pendingDelete ||
        (!chosen && (sectionActionBlocked(cur) || cur.tabSectionDialog || cur.overviewLoading)) ||
        cur.composerOwner !== before.composerOwner ||
        cur.preferences.snoozedTabs !== queue || cur.board.workspacePath !== before.board.workspacePath) return;
    if (!owners) {
      if (chosen) pushToast('warning', 'Could not verify this chat. Try again later.');
      return;
    }
    const result = reconcileSnoozes(cur, owners, Date.now(), chosen);
    if (result.snoozedTabs !== queue && !updatePreferences(result, true)) {
      pushToast('warning', 'Could not save the returning tabs. Try again later.');
      return;
    }
    for (const tab of candidates) checkedSnoozes.current.add(tab);
    if (chosen && result.snoozedTabs.includes(chosen)) {
      pushToast('info', 'Waiting for a tab slot and the original project.');
    } else if (chosen && result.openTabs.length === cur.preferences.openTabs.length) {
      pushToast('info', 'This saved tab is no longer available.');
    }
  }

  function rememberClosed(records: readonly OpenTab[], source: AppState) {
    if (records.length === 0) return;
    // Capture the original board. Closing the active tab may have already
    // crossed workspaces by the time the neighbour finished opening.
    const closedAt = Date.now();
    const additions = records.map((tab) => ({
      ...tab, closedAt, owner: closedOwner(source, tab.sessionId) ?? undefined,
      worker: workerParentId(source.board, tab.sessionId) !== null,
    }));
    update((s) => ({ ...s, closedTabs: [...s.closedTabs, ...additions].slice(-MAX_CLOSED_TABS) }));
  }

  /** Switch to a tab by id. T56/T64: switching tabs while a turn runs is
   *  allowed for any target — same runtime, another model, a new session or
   *  another workspace (cross-workspace tabs delegate to the cross-workspace
   *  opener); the running turn keeps running. */
  async function activateTabRecord(tabId: string, localFocus?: () => boolean, localTab?: TabDestination) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    const prefs = cur.preferences;
    const tab = prefs.openTabs.find((entry) => entry.id === tabId);
    if (!tab) return;
    // T31: a pending-deleted thread's tab stays visible until commit but can't
    // be re-opened during the undo window (that would resurrect it).
    if (cur.pendingDelete !== null && cur.pendingDelete.hiddenIds.includes(tab.sessionId)) {
      pushToast('info', 'Session deleted.');
      return;
    }
    if (tab.sessionId === cur.board.activeSessionId) {
      // T73: activating a tab touches its LRU recency (visible order unchanged).
      const touched = activateTab(prefs.openTabs, prefs.activeTabId, tab.id);
      updatePreferences({ openTabs: touched.tabs, activeTabId: touched.activeTabId });
      clearSessionUnread(tab.sessionId);
      update((s) => ({
        ...s,
        view: 'workbench',
        ...returningTabFocus(s),
        projectMenuAnchor: null,
        sessionMenu: null,
        searchInitialQuery: '',
      }));
      return;
    }
    if (
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      cur.workspaceBusy ||
      isUpdateInFlight(cur.update.phase) ||
      currentPermission(cur.board.permissions) !== null
    ) {
      return;
    }
    const backgroundTab = cur.backgroundTabs.find((row) => row.tabId === tab.id && row.id === tab.sessionId);
    if (backgroundTab && !backgroundOwner(cur, backgroundTab)) {
      pushToast('info', unavailableBackground);
      return;
    }
    const priorActive = prefs.activeTabId;
    // T73: touching the target tab makes it most-recently-used before the
    // session switch; the sync effect keeps it active once the board lands.
    const touched = activateTab(prefs.openTabs, prefs.activeTabId, tab.id);
    updatePreferences({ openTabs: touched.tabs, activeTabId: touched.activeTabId });
    // T62: an All-projects open can leave a tab for another project's session.
    // `load_session` is workspace-scoped, so cross-project tabs route through
    // `open_session_anywhere` exactly like a sidebar row; tabs in the active
    // workspace keep the lighter board path.
    const inBoard =
      cur.board.activeSessionId === tab.sessionId ||
      cur.board.sessions.some((entry) => entry.id === tab.sessionId);
    if (inBoard) await handleSelectSession(tab.sessionId, { focusComposer: localFocus, localOnly: !!localFocus, localTab });
    else if (!localFocus) await handleOpenSession(tab.sessionId, { backgroundTab });
    const after = ref.current;
    if (localTab && (after.board.workspacePath !== localTab.workspace ||
        after.preferences.activeTabId !== tab.id || after.pendingSessionId !== null)) return;
    if (after.board.activeSessionId === tab.sessionId) {
      if (after.preferences.activeTabId !== tab.id) updatePreferences({ activeTabId: tab.id });
      return;
    }
    // Failed load: restore the previous active tab and drop a stale tab.
    const known =
      after.board.sessions.some((session) => session.id === tab.sessionId) ||
      (after.overview?.sessions ?? []).some((session) => session.id === tab.sessionId);
    if (known) {
      updatePreferences({ activeTabId: priorActive });
    } else {
      const restoredTabs = after.preferences.openTabs.filter((entry) => entry.id !== tab.id);
      updatePreferences({
        openTabs: restoredTabs,
        activeTabId:
          priorActive !== null && restoredTabs.some((entry) => entry.id === priorActive)
            ? priorActive
            : null,
      });
      pushToast('info', 'Session unavailable.');
    }
  }

  function sessionCloseBlocked(cur: AppState): string | undefined {
    if (settingsActionLocked(cur) || cur.worktreeBusy || cur.permissionPending) return 'Another action is in progress';
    const { activeTabId, openTabs } = cur.preferences;
    if (!activeTabId || !openTabs.some((tab) =>
      tab.id === activeTabId && tab.sessionId === cur.board.activeSessionId)) return 'No active tab';
    // Text is retained in the draft store. Inline editors and staged context
    // belong to the current surface and cannot safely follow a switch.
    if (document.querySelector('[data-source-editor], [data-review-comment-input]') ||
        editingQuoteComment(cur.quotes)) return 'Save or cancel the comment first';
    if (document.querySelector('.followup-queue-edit-input')) return 'Finish editing the queued prompt first';
    return historySwitchBlocked(cur);
  }

  function closeActiveSessionTab() {
    const cur = ref.current;
    const tabId = cur.preferences.activeTabId;
    if (cur.view !== 'workbench' || !tabId || cur.composerOwner !== state.composerOwner ||
        tabId !== state.preferences.activeTabId) return;
    void closeTabById(tabId);
  }

  /** Close a tab: non-active closes immediately; the active tab selects its
   *  neighbour or lands on Home. T56: closing the active tab while a turn runs
   *  only changes what is displayed; the turn keeps running in the background. */
  async function closeTabById(tabId: string) {
    if (ref.current.navigating) return;
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    const prefs = cur.preferences;
    const result = closeTabRecord(prefs.openTabs, prefs.activeTabId, tabId);
    if (result.closed === null) return;
    if (tabId !== prefs.activeTabId) {
      updatePreferences({ openTabs: result.tabs });
      rememberClosed([result.closed], cur);
      return;
    }
    const blocked = sessionCloseBlocked(cur);
    if (blocked) {
      pushToast('info', blocked);
      return;
    }
    if (result.activeTabId !== null && result.nextSessionId !== null) {
      await activateTabRecord(result.activeTabId);
      const after = ref.current;
      if (after.board.activeSessionId === result.nextSessionId &&
          after.preferences.activeTabId === result.activeTabId &&
          after.preferences.openTabs.some((entry) => entry.id === tabId && entry.sessionId === result.closed?.sessionId)) {
        updatePreferences({
          openTabs: after.preferences.openTabs.filter((entry) => entry.id !== tabId),
          activeTabId: result.activeTabId,
        });
        rememberClosed([result.closed], cur);
      }
      return;
    }
    // Last tab closed → Home with no active tab (the loaded session stays in
    // the sidebar; clicking it opens a fresh tab).
    rememberClosed([result.closed], cur);
    updatePreferences({ openTabs: [], activeTabId: null });
    showHomeAfterLastTab();
  }

  function showHomeAfterLastTab() {
    update((s) => ({
      ...s,
      view: 'home',
      projectMenuAnchor: null,
      sessionMenu: null,
      workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
      searchInitialQuery: '',
    }));
    void refreshHomeOverview(true);
  }

  function navigationLocked(cur: AppState): boolean {
    return !!cur.secretEditor || cur.switchingEffort !== null || cur.selection !== null || displayTransitionLocked(cur);
  }

  function terminalLeaderAvailable(s: AppState): boolean {
    return s.terminalOpen && workbenchInputAvailable(s);
  }

  function workbenchInputAvailable(s: AppState, draftPicker = false): boolean {
    return !navigationLocked(s) && s.view === 'workbench' && !s.worktreeBusy &&
      !s.permissionPending && !s.board.permissions.length && !s.questions.pending.length && !s.usageSession &&
      !s.secretRequests.pending.length && !s.findOpen && !s.fileViewerOpen && (!s.paletteOpen || draftPicker) &&
      !s.quickOpenOpen && !s.modelPickerOpen && !s.mcpPickerOpen && !s.messageNavSession &&
      !s.sessionMenu && !s.projectMenuAnchor && (!s.worktreeMenuAnchor || draftPicker) && !s.renameOpen &&
      !s.rewindTarget && !s.moveTarget && !s.deleteTarget && !s.diagnostics && !s.artifactLibrary &&
      s.fast?.status !== 'confirming';
  }

  function primaryComposerAvailable(s: AppState, parent = workerParentId(s.board)): boolean {
    return workbenchInputAvailable(s) && !selectionTransition(s) && !s.attachmentRead &&
      !s.board.cancelling && !s.workspaceDock.expanded && parent === null &&
      (s.board.activeSession?.id ?? null) === s.board.activeSessionId;
  }

  const readingKeys = useReadingKeys(state.preferences.screenReader);
  const readingNow = useRef(readingKeys);
  useLayoutEffect(() => { readingNow.current = readingKeys; }, [readingKeys]);

  // A tab can take time to load. Consult the latest reader setting, but only
  // transfer focus from the original control, never a later edit or window.
  function sessionEntryFocus(source = document.activeElement) {
    // Capture after marking the load pending, which advances the draft revision.
    const { composerRevision, focusSignal } = ref.current;
    const ticket = focusReturnTicket.current;
    return (s: AppState, sessionId: string | null) => {
      const signal = s.focusSignal + 1;
      const reader = s.preferences.screenReader === 'on' ||
        (s.preferences.screenReader === 'auto' && readingNow.current);
      const unchanged = s.composerRevision === composerRevision && s.focusSignal === focusSignal;
      return {
        focusSignal: signal,
        browseEntry: sessionId && reader ? {
          signal, sessionId, ticket: unchanged ? ticket : null, source: source ? new WeakRef(source) : null,
        } : undefined,
      };
    };
  }

  // Re-selecting an open tab from Settings remounts the composer even when
  // there is no session load. A previous explicit edit must not focus it again.
  function returningTabFocus(s: AppState) {
    if (s.view === 'workbench') return null;
    const focus = sessionEntryFocus()(s, s.board.activeSessionId);
    return focus.browseEntry ? focus : null;
  }

  useLayoutEffect(() => {
    const entry = state.browseEntry;
    const cur = ref.current;
    if (!entry || entry !== cur.browseEntry || entry.signal !== cur.focusSignal ||
        entry.sessionId !== cur.board.activeSessionId || entry.ticket !== focusReturnTicket.current ||
        cur.view !== 'workbench' || cur.pendingSessionId || cur.findOpen || cur.fileViewerOpen ||
        !windowFocusedRef.current || document.hidden || !readingKeys ||
        document.querySelector('[aria-modal="true"], [data-context-menu], [role="menu"], [data-question-dock]')) return;
    const current = document.activeElement;
    if (current && current !== document.body && current !== entry.source?.deref()) return;
    const title = document.querySelector<HTMLElement>(
      '.session-panel-header [data-session-heading], .workbench-shell .new-thread-stage[tabindex="-1"]',
    );
    if (!title || title.closest('[inert], [hidden], [aria-hidden="true"]')) return;
    title.focus({ preventScroll: true });
  }, [state.browseEntry]);

  const editorFocusSignal = state.browseEntry?.signal === state.focusSignal ? 0 : state.focusSignal;
  const composeInput = useTypeToCompose(state, () => {
    const cur = ref.current;
    if (readingKeys || cur.preferences.screenReader === 'on') return null;
    if (!windowFocusedRef.current || !workbenchInputAvailable(cur) || cur.shellMode ||
        cur.terminalOpen || dockTabOpen(cur.workspaceDock, 'browser') || cur.workspaceDock.expanded ||
        workerParentId(cur.board) !== null || sendInFlightRef.current || mcpPromptBusyRef.current) return null;
    return cur;
  });

  function historyTarget(cur: AppState, direction: Direction): Place | null {
    if (navigationLocked(cur) || !cur.navigation.current) return null;
    const target = destination(cur.navigation, direction);
    if (target?.kind === 'session' &&
      (cur.pendingDelete?.hiddenIds.includes(target.sessionId) ||
       !cur.preferences.openTabs.some((t) => t.id === target.tabId && t.sessionId === target.sessionId))) {
      return null;
    }
    if (target?.kind === 'draft' && target.workspace !== cur.board.workspacePath) return null;
    return target;
  }

  async function navigateHistory(direction: Direction) {
    const cur = ref.current;
    const target = historyTarget(cur, direction);
    if (!target) return;
    update((s) => ({ ...s, navigating: true }));
    try {
      switch (target.kind) {
        case 'home':
          handleOpenHome();
          break;
        case 'search':
          handleOpenSearch();
          break;
        case 'settings':
          openSettingsView(target.tab);
          break;
        case 'draft':
          await enterNewThread();
          if (ref.current.board.activeSessionId !== null || ref.current.view !== 'workbench') return;
          break;
        case 'session': {
          // Load first. Activating the destination speculatively would change
          // recency on failure and could evict an unrelated tab at the cap.
          if (target.sessionId !== cur.board.activeSessionId) {
            await handleOpenSession(target.sessionId, { fromMention: true });
          }
          const after = ref.current;
          if (after.board.activeSessionId !== target.sessionId) return;
          const { openTabs, activeTabId } = after.preferences;
          if (!openTabs.some((t) => t.id === target.tabId && t.sessionId === target.sessionId)) return;
          const selected = activateTab(openTabs, activeTabId, target.tabId);
          updatePreferences({ openTabs: selected.tabs, activeTabId: selected.activeTabId });
          update((s) => ({ ...s, view: 'workbench' }));
          break;
        }
      }
      update((s) => destination(s.navigation, direction) === target
        ? { ...s, navigation: traverse(s.navigation, direction) } : s);
    } finally {
      update((s) => ({ ...s, navigating: false }));
    }
  }

  function historySwitchBlocked(cur: AppState) {
    if (cur.shellMode) return 'Leave shell mode first';
    if (cur.attachmentRead) return 'Finish adding files first';
    if (cur.pendingAttachments.length || cur.quotes.length) return 'Send or remove staged context first';
    if (cur.rejected?.activeSessionId === null) return 'Recover or dismiss the failed draft first';
    if (cur.draft && cur.draft !== draftForSession(cur.board.activeSessionId)) return 'Finish editing this draft first';
  }

  function workerNavigationBlocked(cur: AppState) {
    if (!workbenchInputAvailable(cur, true) || cur.worktreeMenuAnchor || cur.board.cancelling ||
        cur.setupFromComposer || cur.importing || cur.worktreeBusy) return 'Finish the current action first';
    if (document.querySelector('[data-source-editor], [data-review-comment-input], .followup-queue-edit-input')) {
      return 'Finish editing before switching chats';
    }
    return historySwitchBlocked(cur);
  }

  function openWorkerActivity(anchor: HTMLElement) {
    const cur = ref.current;
    if (!activeWorkers || cur.workerActivity || workerReviewBlocked(cur) ||
        !sameWorkerOwner(activeWorkers, activeWorkerOwner(cur))) return;
    update((s) => ({ ...s, workerActivity: { owner: activeWorkers, anchor, revision: 0 },
      sessionMenu: null, projectMenuAnchor: null, worktreeMenuAnchor: null }));
  }

  function closeWorkerActivity() {
    const activity = state.workerActivity;
    if (!activity || ref.current.workerActivity !== activity) return;
    update((s) => ({ ...s, workerActivity: null }));
    deferShellFocus(activity.anchor, () => {
      if (!sameWorkerOwner(activity.owner, activeWorkerOwner(ref.current)) || !canUseWorkbenchOverlay()) return;
      focusHeaderAction(activity.anchor, document.querySelector('.worker-activity-trigger'));
    });
  }

  function browseWorkers(anchor?: HTMLElement) {
    const cur = ref.current;
    if (cur.composerOwner !== state.composerOwner || workerNavigationBlocked(cur) ||
        !workerFamilyFor(cur).rows.length) return;
    if (cur.paletteOpen) switchPalette('workers');
    else openPalette('workers', anchor);
  }

  function openWorker(choice: WorkerChoice | undefined) {
    const cur = ref.current;
    if (!choice || cur.composerOwner !== state.composerOwner || workerNavigationBlocked(cur) ||
        !sameWorkerChoice(workerFamilyFor(cur), choice)) return;
    if (cur.paletteOpen) closePalette(false);
    void handleSelectSession(choice.id, { worker: choice, focusComposer: false });
  }

  function closedSearchFor(cur: AppState): { scope: ClosedSearch; sessions: HomeSession[] } {
    const sessions = [
      ...(cur.overview?.sessions ?? []),
      ...cur.board.sessions.map((row) => ({ ...row, workspace_path: cur.board.workspacePath })),
    ];
    const closed = availableClosedTabs(cur);
    const resolved = new Map<ClosedTab, string>();
    for (const tab of closed) {
      if (!cur.closedLookup?.owners.has(tab)) continue;
      const owner = restoredOwner(cur, tab);
      if (owner) resolved.set(tab, owner.workspace);
    }
    return {
      sessions,
      scope: {
        open: cur.preferences.openTabs,
        snoozed: cur.preferences.snoozedTabs,
        closed, resolved, checking: checkingClosedTabs(cur),
        activeSessionId: cur.board.activeSessionId,
        blocked: settingsActionLocked(cur) ? 'Another action is in progress' : undefined,
        switchBlocked: historySwitchBlocked(cur),
        excluded: new Set([
          ...cur.sessionUi.hidden, ...cur.sessionUi.archived, ...cur.emptySessionIds,
          ...(cur.pendingDelete?.hiddenIds ?? []),
        ]),
      },
    };
  }

  function pickHistory(hit: ClosedHit, query: string) {
    const cur = ref.current;
    if (!cur.paletteOpen || cur.paletteMode !== 'closed' || reopeningTabRef.current ||
        !sameComposerOrigin(state.board, cur.board)) return;
    const fresh = closedSearchFor(cur);
    if (!closedSearchRows(fresh.sessions, query, fresh.scope).some((row) => sameClosedHit(hit, row))) {
      pushToast('info', 'This list changed. Choose a tab again.');
      return;
    }
    closePalette(false);
    if (hit.tab) void reopenClosedTab(hit.tab);
    else void handleOpenSession(hit.sessionId, { fromHistory: true });
  }

  async function reopenClosedTab(chosen?: ClosedTab) {
    if (ref.current.navigating) return;
    const cur = ref.current;
    if (
      cur.phase !== 'ready' || cur.setupReconfigure || cur.pendingSessionId !== null ||
      cur.resyncing || cur.workspaceBusy || isUpdateInFlight(cur.update.phase) ||
      reopeningTabRef.current !== null
    ) return;
    const available = availableClosedTabs(cur);
    const last = chosen ?? available.at(-1);
    if (chosen && !available.includes(chosen)) return;
    if (!last) {
      pushToast('info', 'No closed tabs.');
      return;
    }
    if (cur.pendingDelete?.hiddenIds.includes(last.sessionId)) {
      pushToast('info', 'Session deleted.');
      return;
    }
    if (settingsActionLocked(cur)) return;
    const blocked = last.sessionId !== cur.board.activeSessionId && historySwitchBlocked(cur);
    if (blocked) {
      pushToast('info', blocked);
      return;
    }
    // A failed reopen must not consume the history item or evict a live tab.
    // Only a tab closed during this launch can follow an explicit move.
    // A relaunch also asks the host to verify the owner before switching.
    reopeningTabRef.current = last;
    try {
      if (last.sessionId !== cur.board.activeSessionId) {
        await handleOpenSession(last.sessionId, { fromHistory: true, restoredTab: last.restored ? last : undefined });
      }
      const after = ref.current;
      if (after.board.activeSessionId !== last.sessionId || !availableClosedTabs(after).includes(last)) return;
      const reopened = reopenTabModel(
        after.preferences.openTabs,
        after.preferences.activeTabId,
        last,
        tabAutoOptions(after),
      );
      if (reopened.restored === null) return;
      updatePreferences({ openTabs: reopened.tabs, activeTabId: reopened.activeTabId });
      update((s) => ({
        ...s,
        closedTabs: s.closedTabs.filter((tab) => tab !== last),
        view: 'workbench',
      }));
    } finally {
      reopeningTabRef.current = null;
    }
  }

  /** T27: duplicate a specific tab (right-click menu). The active tab path is
   *  the existing behavior (new tab id, no backend switch); a background tab is
   *  activated first so its duplicate points at the live session. */
  async function duplicateTabById(tabId: string) {
    if (ref.current.navigating) return;
    let cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    const tab = cur.preferences.openTabs.find((entry) => entry.id === tabId);
    if (!tab) return;
    if (cur.preferences.activeTabId !== tabId) {
      await activateTabRecord(tabId);
      cur = ref.current;
      if (cur.board.activeSessionId !== tab.sessionId) return;
    }
    const result = duplicateTabModel(
      cur.preferences.openTabs,
      cur.preferences.activeTabId,
      tabId,
      tabAutoOptions(cur),
    );
    if (result.duplicated === null) return;
    updatePreferences({ openTabs: result.tabs, activeTabId: result.activeTabId });
    update((s) => ({
      ...s,
      view: 'workbench',
      projectMenuAnchor: null,
      sessionMenu: null,
    }));
  }

  /** Duplicate the active tab: same session, new tab id, no new session or
   *  backend switch (the runtime stays on the same live session). */
  function duplicateActiveTab() {
    const activeTabId = ref.current.preferences.activeTabId;
    if (activeTabId === null) {
      pushToast('info', 'No active tab.');
      return;
    }
    void duplicateTabById(activeTabId);
  }

  /** T27: close every tab except the right-clicked one (activates a background
   *  target first, matching the tab menu's Close others action). */
  async function closeOtherTabsFor(tabId: string) {
    let cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    const tab = cur.preferences.openTabs.find((entry) => entry.id === tabId);
    if (!tab) return;
    if (cur.preferences.activeTabId !== tabId) {
      await activateTabRecord(tabId);
      cur = ref.current;
      if (cur.board.activeSessionId !== tab.sessionId) return;
    }
    const result = closeOtherTabs(cur.preferences.openTabs, cur.preferences.activeTabId, tabId);
    if (result.closed.length === 0) return;
    updatePreferences({ openTabs: result.state.tabs, activeTabId: result.state.activeTabId });
    rememberClosed(result.closed, cur);
  }

  function closeOtherTabsAction() {
    if (ref.current.navigating) return;
    const activeTabId = ref.current.preferences.activeTabId;
    if (activeTabId === null) return;
    void closeOtherTabsFor(activeTabId);
  }

  function closeAllTabsAction() {
    if (ref.current.navigating) return;
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    if (cur.preferences.openTabs.length === 0) return;
    const tabs = cur.preferences.openTabs;
    const activeTab = tabs.find((tab) => tab.id === cur.preferences.activeTabId) ?? null;
    const result = closeAllTabs(tabs);
    // Active tab last so ⇧⌘T reopens the one the user was just looking at.
    const ordered = activeTab
      ? [...result.closed.filter((tab) => tab.id !== activeTab.id), activeTab]
      : result.closed;
    updatePreferences({ openTabs: [], activeTabId: null });
    rememberClosed(ordered, cur);
    update((s) => ({
      ...s,
      view: 'home',
      projectMenuAnchor: null,
      sessionMenu: null,
      workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
      searchInitialQuery: '',
    }));
    void refreshHomeOverview(true);
  }

  /** T27/T73: right-click tab menu (Top tabs + the compact Side tab strip)
   *  using the T22/T73 helpers. Every row is a real handler; the last row opens
   *  the existing session actions menu for the tab's session. */
  function openTabContextMenu(tabId: string, anchor: HTMLElement, point?: ContextMenuPoint) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure || isUpdateInFlight(cur.update.phase)) {
      return;
    }
    const tab = cur.preferences.openTabs.find((entry) => entry.id === tabId);
    if (!tab) return;
    const at = point ?? pointFromElement(anchor);
    const { title } = tabDetailsFor(tab.sessionId, board.activeSession);
    const session =
      cur.board.sessions.find((entry) => entry.id === tab.sessionId) ??
      (cur.board.activeSession?.id === tab.sessionId ? cur.board.activeSession : null);
    // T78: a running tab's context menu gains Stop turn (targeted at the tab's
    // session id; the active tab/display never changes, other turns keep going).
    const tabRunning = runningSessionIdsForTabs(cur.board).has(tab.sessionId);
    const tabStopping =
      tabRunning && cur.stoppingSessionIds.includes(tab.sessionId);
    const specs = tabMenuSections({
      isActive: cur.preferences.activeTabId === tab.id,
      tabCount: cur.preferences.openTabs.length,
      canReopen: availableClosedTabs(cur).length > 0,
      canOpenSession: session !== null,
      tabRunning,
      tabStopping,
    });
    const sections = toContextSections(specs, TAB_MENU_ICONS, {
      'tab-stop': {
        onSelect: () => {
          void handleStopSessionTurn(tab.sessionId);
        },
      },
      'tab-open': {
        onSelect: () => {
          void activateTabRecord(tabId);
        },
      },
      'tab-duplicate': {
        onSelect: () => {
          void duplicateTabById(tabId);
        },
      },
      'tab-close': {
        onSelect: () => {
          void closeTabById(tabId);
        },
      },
      'tab-close-others': {
        onSelect: () => {
          void closeOtherTabsFor(tabId);
        },
      },
      'tab-close-all': {
        onSelect: () => {
          closeAllTabsAction();
        },
      },
      'tab-reopen': {
        onSelect: () => {
          void reopenClosedTab();
        },
      },
      'tab-closed-search': { onSelect: () => showClosedSearch(anchor) },
      'tab-session-actions': {
        onSelect: () => {
          if (session) openSessionMenu(tab.sessionId, anchor, at, {
            session, workspacePath: cur.board.workspacePath, source: 'board',
          });
        },
      },
    });
    const organization = [...sectionMenuItems(cur, tab, anchor), ...moveTabMenuItems(tab.id, anchor)];
    const rename = prepareTabRename(tab.id);
    if (rename) organization.unshift({
      id: 'tab-rename', label: 'Rename session…', icon: Pencil,
      description: 'Double-click the tab to rename this session',
      shortcut: tab.id === cur.preferences.activeTabId ? shortcuts.rename : undefined,
      onSelect: () => renameFromTabMenu(anchor, rename),
    });
    if (cur.preferences.snoozeTabs && !cur.tabSelection && !sectionActionBlocked(cur)) {
      const target = snoozeTarget(cur, tab);
      if (target) organization.push({
        id: 'snooze-tab', label: 'Snooze tab…', icon: Clock3,
        onSelect: () => {
          const latest = ref.current;
          if (anchor.isConnected && latest.composerOwner === cur.composerOwner &&
              latest.preferences.snoozeTabs && !sectionActionBlocked(latest) &&
              sameSnoozeTarget(latest, target)) openSnoozeTab(target, anchor);
        },
      });
    }
    if (organization.length) {
      const multi = cur.tabSelection?.surface === 'tabs' && cur.tabSelection.ids.length > 1 &&
        cur.tabSelection.ids.includes(tab.sessionId);
      sections.splice(multi ? 0 : 1, multi ? sections.length : 0, { id: 'organize', items: organization });
    }
    hideContextMenu();
    showContextMenu({
      x: at.x,
      y: at.y,
      label: `Tab actions for ${title}`,
      menuId: 'tab-context-menu',
      testId: 'context-menu-tab',
      width: 248,
      estimatedHeight: 382 + organization.length * 34,
      anchor,
      fallbackFocus: composerFallback(),
      header: { title, meta: 'Tab' },
      sections,
    });
  }

  /** T27: Home/Search session row → existing session actions menu at the
   *  pointer. `session`/`workspacePath` carry the cross-workspace identity; the
   *  action handlers switch workspace when an action needs the backend. */
  function openSessionRowContextMenu(
    session: HomeSession,
    anchor: HTMLElement,
    point?: ContextMenuPoint,
  ) {
    const dto: SessionDto = homeSessionToDto(session);
    openSessionMenu(session.id, anchor, point ?? pointFromElement(anchor), {
      session: dto,
      workspacePath: session.workspace_path,
      source: ref.current.view === 'search' ? 'search' : 'overview',
    });
  }

  function projectNameEditable(s: AppState, target: ProjectNameTarget) {
    return !document.hidden && !s.overviewLoading && !s.overviewError &&
      target.anchor.isConnected && target.anchor.matches('button:enabled') &&
      target.anchor.dataset.projectPath === target.path && validProjectNamePath(target.path) &&
      s.projectNames.get(target.path) === target.before && ownsProjectName(s, target);
  }

  function finishProjectName(target: ProjectNameTarget | null, apply: boolean, name?: string) {
    const cur = ref.current;
    if (!target || cur.projectNameTarget !== target) return;
    let projectNames = cur.projectNames;
    if (apply) {
      if (cur.overviewLoading) return 'Wait for projects to finish loading, then try again.';
      const result = projectNameEditable(cur, target)
        ? saveProjectName(target.path, target.before, name) : 'changed';
      if (result === 'changed') return 'The project changed. Reopen it to edit the current name.';
      if (result === 'full') return 'Remove another display name before adding a new one.';
      if (result === 'failed') return 'Could not save the display name in this profile.';
      projectNames = result;
    }
    update((s) => ({ ...s, projectNames, projectNameTarget: null }));
    requestAnimationFrame(() => {
      const latest = ref.current;
      if (latest.view !== target.view || latest.composerOwner !== target.owner || sectionActionBlocked(latest) ||
          latest.tabSectionDialog || document.activeElement !== document.body) return;
      // A new label can remove this row from a filtered Settings list.
      const fallback = target.view === 'settings' ? '.settings-projects-search input' : '.home-add-project';
      const anchor = target.anchor.isConnected ? target.anchor : document.querySelector<HTMLElement>(fallback);
      anchor?.focus({ preventScroll: true });
    });
  }

  /** Home may also attach the unread rows shown when the menu was opened. */
  function openProjectRowContextMenu(
    project: HomeProject,
    anchor: HTMLElement,
    point?: ContextMenuPoint,
    query?: string,
  ) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    const at = point ?? pointFromElement(anchor);
    const isCurrent = sameProjectPath(project.path, cur.board.workspacePath);
    const canOpen =
      cur.pendingSessionId === null &&
      !cur.resyncing &&
      !cur.workspaceBusy &&
      !isUpdateInFlight(cur.update.phase);
    const canSearchProject = (s: AppState) => query !== undefined && s.view === 'home' &&
      s.composerOwner === cur.composerOwner && s.board.workspacePath === cur.board.workspacePath &&
      anchor.isConnected && !s.tabSectionDialog && !sectionActionBlocked(s) &&
      s.overview?.workspace_path === s.board.workspacePath &&
      s.overview.projects.some((entry) => entry.path === project.path);
    const offerSearch = canSearchProject(cur);
    const targets = project.activity?.readable;
    const revision = homeReadRevision.current;
    const hidden = previousHidden.current;
    const current = () => {
      const s = ref.current;
      return canSearchProject(s) && anchor.matches('button.home-project-row:enabled') &&
        !document.hidden && !s.overviewLoading && !s.overviewError && s.overview === cur.overview &&
        revision === homeReadRevision.current && s.sessionUi === cur.sessionUi &&
        s.tabFailures === cur.tabFailures && s.pendingDelete === cur.pendingDelete &&
        s.board.sessions === cur.board.sessions && s.board.activeSession === cur.board.activeSession &&
        s.board.runningSessionId === cur.board.runningSessionId &&
        s.board.runningSessionIds === cur.board.runningSessionIds && s.board.busy === cur.board.busy &&
        hidden === previousHidden.current;
    };
    const readableCount = targets?.length && current() ? targets.length : 0;
    const nameTarget: ProjectNameTarget = {
      owner: cur.composerOwner, workspace: cur.board.workspacePath, view: query === undefined ? 'settings' : 'home',
      path: project.path, folder: project.name, before: cur.projectNames.get(project.path), anchor,
    };
    const canEditName = projectNameEditable(cur, nameTarget);
    const specs = projectMenuSections({
      canEditName,
      path: project.path,
      isCurrent,
      canOpen,
      offerSearch,
      readableCount,
      revealLabel: REVEAL_LABEL,
    });
    const sections = toContextSections(specs, PROJECT_MENU_ICONS, {
      'project-open': {
        onSelect: () => {
          handleSelectProject(project.path);
        },
      },
      'project-name': {
        onSelect: () => {
          const s = ref.current;
          if (!canEditName || s.projectNameTarget || !projectNameEditable(s, nameTarget)) return;
          update((state) => ({ ...state, projectNameTarget: nameTarget }));
        },
      },
      'project-search': {
        onSelect: () => {
          if (canSearchProject(ref.current)) handleOpenSearch(query, project.path);
        },
      },
      'project-read': {
        restoreFocusOnSelect: true,
        onSelect: async () => {
          if (!readableCount || !targets) return;
          const verified = current() && await verifyHomeRead(
            cur.board.workspacePath, project.path, targets, closedChatOwners, getHomeOverview,
          );
          const result = verified && current()
            ? saveHomeRead(cur.sessionUi, targets.map((row) => row.id)) : 'stale';
          if (typeof result === 'string') {
            if (anchor.isConnected && ref.current.view === 'home') pushToast('warning',
              result === 'failed' ? 'Could not save the read marks. No chats were changed.'
                : 'Could not verify the recent chats. No marks were changed.');
            return;
          }
          update((s) => ({ ...s, sessionUi: result }));
          pushToast('success', `Marked ${readableCount} recent chat${readableCount === 1 ? '' : 's'} as read.`);
        },
      },
      'project-copy-path': {
        restoreFocusOnSelect: true,
        onSelect: async () => {
          const ok = await copyToClipboard(project.path);
          pushToast(
            ok ? 'success' : 'error',
            ok ? 'Project path copied.' : 'Could not copy the project path.',
          );
        },
      },
      'project-reveal': {
        onSelect: () => {
          // The host reveals the active workspace root only; never send an
          // absolute project path (non-current rows have this item disabled).
          void handleRevealInFiles(null);
        },
      },
    });
    hideContextMenu();
    showContextMenu({
      x: at.x,
      y: at.y,
      label: `Project actions for ${nameTarget.before ?? project.name}`,
      menuId: 'project-context-menu',
      testId: 'context-menu-project',
      width: readableCount ? 248 : 220,
      estimatedHeight: readableCount ? 208 : offerSearch ? 176 : 144,
      anchor,
      fallbackFocus: composerFallback(),
      header: { title: nameTarget.before ?? project.name, meta: project.path },
      sections,
    });
  }

  /** T27: sidebar project switcher → Switch project… (existing project menu) +
   *  Copy path. */
  function openProjectSwitcherContextMenu(anchor: HTMLElement, point?: ContextMenuPoint) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    const at = point ?? pointFromElement(anchor);
    const path = cur.board.workspacePath;
    if (path.trim().length === 0) return;
    const canOpen =
      !cur.workspaceBusy &&
      cur.pendingSessionId === null &&
      !cur.resyncing &&
      !isUpdateInFlight(cur.update.phase);
    const specs = projectSwitcherMenuSections({ path, canOpen, revealLabel: REVEAL_LABEL });
    const sections = toContextSections(specs, PROJECT_MENU_ICONS, {
      'project-switch': {
        onSelect: () => {
          openProjectMenu(anchor);
        },
      },
      'project-copy-path': {
        restoreFocusOnSelect: true,
        onSelect: async () => {
          const ok = await copyToClipboard(path);
          pushToast(
            ok ? 'success' : 'error',
            ok ? 'Project path copied.' : 'Could not copy the project path.',
          );
        },
      },
      'project-reveal': {
        restoreFocusOnSelect: true,
        onSelect: () => {
          void handleRevealInFiles(null);
        },
      },
    });
    hideContextMenu();
    showContextMenu({
      x: at.x,
      y: at.y,
      label: 'Project actions',
      menuId: 'project-switcher-context-menu',
      testId: 'context-menu-project',
      width: 212,
      estimatedHeight: 112,
      anchor,
      fallbackFocus: composerFallback(),
      header: { title: workspaceBasename(path), meta: 'Project' },
      sections,
    });
  }

  function localKeyboardTab(id: string): TabDestination | undefined {
    const s = ref.current;
    const tab = s.preferences.openTabs.find((item) => item.id === id);
    if (!tab || s.pendingDelete?.hiddenIds.includes(tab.sessionId) ||
        s.sessionUi.archived.includes(tab.sessionId) || s.sessionUi.hidden.includes(tab.sessionId) ||
        (s.board.activeSessionId !== tab.sessionId && !s.board.sessions.some((row) => row.id === tab.sessionId))) return;
    const owner = closedOwner(s, tab.sessionId);
    if (owner?.workspace === s.board.workspacePath && !sessionIsInAnotherWorkspace(tab.sessionId)) {
      return { id, sessionId: tab.sessionId, ...owner };
    }
  }

  function keyboardRouteBlocked(s: AppState) {
    // The tracked load itself is the only transition allowed here.
    const available = s.pendingSessionId === null ? s : { ...s, pendingSessionId: null };
    return selectionTransition(available) || sectionActionBlocked(available) || s.tabSelection ||
      s.selection || s.switchingEffort || s.setupFromComposer || s.sessionMenu || s.projectMenuAnchor ||
      s.worktreeMenuAnchor || s.board.activeSession?.parent_id !== null || historySwitchBlocked(s);
  }

  async function switchTabByKey(pick: TabPick, keymap: EffectiveKeymap) {
    const cur = ref.current;
    const pending = keyboardTab.current;
    if (pending) {
      if (!pending.valid(cur)) pending.load.cancel();
      else pending.load.pick(visibleSessionTabs(cur), pick, localKeyboardTab);
      return;
    }
    // Never attach a key sequence to a click, palette, history, or project load.
    if (cur.pendingSessionId !== null) return;
    const id = requestedTab(visibleSessionTabs(cur), cur.preferences.activeTabId, pick);
    if (!id) return;
    let destination = localKeyboardTab(id);
    if (!destination || keyboardRouteBlocked(cur) || destination.sessionId === cur.board.activeSessionId) {
      return activateTabRecord(id);
    }

    while (destination) {
      const load: KeyboardTabLoad = new KeyboardTabLoad(destination, keymap, IS_MAC_PLATFORM);
      try {
        // The first press is immediate. activateTabRecord synchronously
        // installs its optimistic tab and pending session before awaiting IPC.
        const task = activateTabRecord(destination.id, load.focus, destination);
        const admitted = ref.current;
        if (admitted.pendingSessionId !== destination.sessionId) return await task;
        const stable = (s: AppState) => load.current &&
          s.board.workspacePath === load.target.workspace && s.tabSections === admitted.tabSections &&
          s.preferences.activeTabId === load.target.id && s.preferences.openTabs === admitted.preferences.openTabs &&
          s.preferences.interfaceLayout === admitted.preferences.interfaceLayout &&
          s.preferences.keymapOverrides === admitted.preferences.keymapOverrides && !keyboardRouteBlocked(s);
        keyboardTab.current = {
          load, valid: (s) => s.pendingSessionId === load.target.sessionId &&
            s.composerRevision === admitted.composerRevision && stable(s),
        };
        await task;
        const after = ref.current;
        if (!load.hasFollowUp || after.pendingSessionId !== null || after.composerOwner !== admitted.composerOwner + 1 ||
            after.board.activeSessionId !== load.target.sessionId || !stable(after) ||
            !sameDestination(load.target, localKeyboardTab(load.target.id)) ||
            getContextMenuRequest() || document.querySelector(
              '[aria-modal="true"], [role="menu"], .composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu',
            )) return;
        destination = load.followUp(visibleSessionTabs(after), localKeyboardTab);
      } finally {
        if (keyboardTab.current?.load === load) keyboardTab.current = null;
        load.cancel();
      }
    }
  }

  function cycleOpenTabs(delta: 1 | -1) {
    const cur = ref.current;
    const next = cycleTab(visibleSessionTabs(cur), cur.preferences.activeTabId, delta);
    if (next !== null) void activateTabRecord(next);
  }

  /** ⇧⌘B: toggle the sidebar in Side tabs (icon rail ↔ full sidebar). In Top
   *  tabs there is no sidebar, and Inbox always keeps its sidebar open, so the
   *  shortcut explains itself with a toast instead of hiding the list. */
  function toggleSidebar() {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    if (cur.preferences.interfaceLayout === 'top') {
      pushToast('info', 'No sidebar in Top tabs.');
      return;
    }
    if (cur.preferences.interfaceLayout === 'inbox') {
      pushToast('info', 'Inbox always keeps the sidebar open.');
      return;
    }
    updatePreferences({ sidebarVisible: !cur.preferences.sidebarVisible });
  }

  /**
   * T66: OpenCode `session.previous.unseen` / `session.next.unseen`. Cycles the
   * unread ∪ waiting threads across every visible project in Inbox display
   * order (wrapping), opening them through the cross-project T64 opener, which
   * marks the target read (T20). Works from Home, Search, Settings, Inbox and
   * the workbench; when nothing is unseen it explains itself with a toast.
   */
  function navigateUnseen(direction: 'previous' | 'next') {
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      cur.workspaceBusy ||
      cur.workspaceOpen ||
      cur.setupReconfigure ||
      isUpdateInFlight(cur.update.phase) ||
      currentPermission(cur.board.permissions) !== null
    ) {
      return;
    }
    const ids = unseenIdsOf(buildInboxModel(inboxInputForState(cur, draftsRef.current)));
    if (ids.length === 0) {
      pushToast('info', 'No unseen sessions.');
      return;
    }
    const target = cycleUnseenId(ids, cur.board.activeSessionId, direction);
    if (target === null) {
      pushToast('info', 'No unseen sessions.');
      return;
    }
    // `handleOpenSession` opens the active workspace's board rows and other
    // projects/archived threads alike, keeps a running turn alive (T56/T64),
    // restores the saved draft and clears the unread mark (T20).
    void handleOpenSession(target);
  }

  function canUseWorkbenchOverlay(): boolean {
    const cur = ref.current;
    return (
      cur.phase === 'ready' &&
      cur.view === 'workbench' &&
      !cur.workspaceStats &&
      !cur.usageSession &&
      !cur.diagnostics &&
      !cur.artifactLibrary &&
      !cur.workerActivity &&
      !cur.sessionJobs &&
      cur.fast?.status !== 'confirming' &&
      !cur.setupReconfigure &&
      !cur.paletteOpen &&
      !cur.renameOpen &&
      cur.deleteTarget === null &&
      cur.moveTarget === null &&
      !cur.workspaceOpen &&
      cur.pendingSessionId === null &&
      !cur.resyncing &&
      !isUpdateInFlight(cur.update.phase) &&
      currentPermission(cur.board.permissions) === null
    );
  }

  function focusFindInput(select = true) {
    const input = findInputRef.current;
    if (!input) return;
    input.focus();
    if (select) input.select();
  }

  async function inspectProvider(owner: object): Promise<ProviderReport> {
    const current = () => {
      const cur = ref.current;
      return isTauri() && cur.diagnostics === owner && !diagnosticsBlocked(cur) &&
        !cur.secretEditor && !cur.permissionPending && !cur.selection;
    };
    if (!current()) return { status: 'changed' };
    const info = await getSetupInfo();
    return current() ? providerReport(ref.current.board, info) : { status: 'changed' };
  }

  function snapshotDiagnostics() {
    const cur = ref.current;
    return createDiagnosticCapture(cur.board, {
      appVersion: cur.appVersion, platform: PLATFORM, desktop: isTauri(), narrow: cur.narrow,
      running: runningSessionIdsOf(cur.board).length,
    });
  }

  function goalChangeBlocked(cur: AppState): string | undefined {
    const { board, preferences } = cur;
    if (cur.fast) return 'Turn off Fast mode to change a goal.';
    if (cur.pendingAttachments.length || cur.quotes.length) return 'Remove attachments and quotes to change a goal.';
    const fallback = workspaceFallback(cur.workspaceAccess, board.workspacePath, preferences.autoAcceptPermissions);
    if (effectiveAccessMode(cur.accessModes, board.activeSessionId, fallback) !== 'ask') {
      return 'Choose Ask access to change a goal.';
    }
    if (queueForSession(queuesRef.current, board.activeSessionId).length) return 'Finish or clear the queued follow-ups first.';
    if (cur.resyncing || sendInFlightRef.current || mcpPromptBusyRef.current) return 'Wait for this chat to finish updating.';
  }

  function showGoal(anchor: HTMLElement | null, slash?: string) {
    const cur = ref.current;
    if (cur.goalSession || !workbenchInputAvailable(cur) || cur.paletteOpen ||
        firstSendRef.current || sendInFlightRef.current || mcpPromptBusyRef.current) return;
    const target = goalTarget(cur.board);
    const blocked = goalBlocked(cur);
    if (!target || blocked) {
      pushToast('info', blocked ?? 'Open a primary chat to manage a goal.');
      return;
    }
    const parsed = goalIntent(slash);
    const command = slash === undefined ? undefined : cur.draft;
    const saved = goalDrafts.current.get(JSON.stringify(target));
    const entry: GoalSession = {
      target, command, intent: parsed.intent, generation: cur.composerOwner, tab: cur.preferences.activeTabId,
      objective: saved && (saved.command === command || parsed.intent === 'status') ? saved.objective : parsed.objective,
      anchor: anchor ?? document.querySelector('.composer-input'),
    };
    update((s) => ({ ...s, goalSession: entry }));
  }

  function canReviewGoal(entry: GoalSession) {
    const cur = ref.current;
    return cur.goalSession === entry && !cur.board.busy && !firstSendRef.current && !goalChangeBlocked(cur) &&
      !goalBlocked(cur) && sameGoalTarget(entry.target, goalTarget(cur.board));
  }

  async function launchGoal(entry: GoalSession, approval: GoalApproval, preview: GoalPreview) {
    if (!canReviewGoal(entry)) throw new Error();
    const { board } = ref.current;
    const first = 'effort' in entry.target;
    const id = preview.session_id;
    if (first && (board.sessions.some((session) => session.id === id) ||
        runningSessionIdsOf(board).includes(id) || hiddenRunningRef.current.has(id))) throw new Error();
    const clearing = preview.action === 'clear';
    const send = async () => {
      const receipt = await approveGoal(approval);
      if (receipt?.session_id !== id || receipt?.cleared !== clearing ||
          receipt.created_workspace !== (first ? board.workspacePath : undefined)) throw new Error();
      return receipt;
    };
    if (!clearing) manualGoals.current.add(id);
    try {
      if (first) {
        const result = await sendFirst(board, send, {
          entry, objective: preview.objective, createdAt: approval.target.created_at,
        });
        goalDrafts.current.delete(JSON.stringify(entry.target));
        if (ref.current.board.activeSessionId === id) afterSessionAdopted(id, result.migrated);
      } else await send();
    } catch (reason) {
      if (!clearing) manualGoals.current.delete(id);
      throw reason;
    }
  }

  function restoredGoalDraft(entry: GoalSession, draft: string) {
    if (entry.command === undefined || draft !== entry.command) return draft;
    const parked = draftForSession(entry.target.chat.session_id);
    return parked === draft || isPrivatePrefix(parked) || isPrivateCommand(parked) ? '' : parked;
  }

  function finishGoal(entry: GoalSession, completed?: 'set' | 'resume' | 'clear' | 'pause') {
    const cur = ref.current;
    if (cur.goalSession !== entry) return;
    if (completed === 'set') goalDrafts.current.delete(JSON.stringify(entry.target));
    const consume = completed && (completed === 'set' || completed === entry.intent || entry.intent === 'status') &&
      entry.command !== undefined && cur.draft === entry.command;
    update((s) => ({
      ...s, goalSession: null, goalRevision: s.goalRevision + 1,
      ...(consume ? {
        draft: restoredGoalDraft(entry, s.draft),
        historyDraft: '', historyCursor: null,
      } : {}),
    }));
    restoreShellFocus(entry.anchor);
  }

  function showSideQuestion(anchor: HTMLElement | null, slash?: string) {
    const cur = ref.current;
    const target = asideTarget(cur.board);
    const blocked = sideQuestionBlocked(cur);
    if (cur.sideQuestion || !workbenchInputAvailable(cur) || cur.paletteOpen ||
        sendInFlightRef.current || mcpPromptBusyRef.current) return;
    if (!target || blocked) {
      pushToast('info', blocked ?? 'Open a primary chat before asking a side question.');
      return;
    }
    const entry: SideQuestion = {
      target, question: slash ?? '', generation: cur.composerOwner,
      tab: cur.preferences.activeTabId, anchor: anchor ?? document.querySelector('.composer-input'),
    };
    const parked = draftForSession(target.chat.session_id);
    update((s) => ({
      ...s, sideQuestion: entry,
      ...(slash === undefined ? {} : {
        draft: parked === cur.draft || isPrivatePrefix(parked) || isPrivateCommand(parked) ? '' : parked,
        historyDraft: '', historyCursor: null,
      }),
    }));
  }

  function dismissSideQuestion() {
    const entry = state.sideQuestion;
    if (!entry || ref.current.sideQuestion !== entry) return;
    update((s) => ({ ...s, sideQuestion: null }));
    restoreShellFocus(entry.anchor);
  }

  function showWorkspaceStats(anchor: HTMLElement | null) {
    const cur = ref.current;
    const { target: chat, mode } = displayedEffort;
    const review = {
      target: { chat, mode, created_at: state.board.activeSession?.created_at ?? null },
      generation: state.composerOwner, tab: state.preferences.activeTabId, anchor,
    };
    if (cur.workspaceStats || cur.paletteOpen || cur.usageSession !== state.usageSession ||
        statsBlocked(cur) || !ownsWorkspaceStats(cur, review)) return;
    usageFocus.current = null;
    update((s) => ({ ...s, usageSession: null, workspaceStats: review,
      projectMenuAnchor: null, sessionMenu: null, worktreeMenuAnchor: null }));
  }

  function dismissWorkspaceStats() {
    const review = state.workspaceStats;
    if (!review || ref.current.workspaceStats !== review) return;
    update((s) => ({ ...s, workspaceStats: null }));
    restoreShellFocus(review.anchor);
  }

  function openUsage(anchor: HTMLElement | null) {
    const cur = ref.current;
    if (cur.usageSession || cur.paletteOpen || usageBlocked(cur)) return;
    usageFocus.current = anchor;
    update((s) => ({
      ...s, usageSession: s.board.activeSessionId,
      projectMenuAnchor: null, sessionMenu: null, worktreeMenuAnchor: null,
    }));
  }

  function closeUsage() {
    const session = ref.current.usageSession;
    if (!session) return;
    const anchor = usageFocus.current;
    usageFocus.current = null;
    update((s) => ({ ...s, usageSession: null }));
    deferShellFocus(anchor, () => {
      const cur = ref.current;
      if (cur.board.activeSessionId === session && !cur.usageSession && !cur.paletteOpen && !usageBlocked(cur)) {
        (anchor?.isConnected ? anchor : scrollerRef.current)?.focus({ preventScroll: true });
      }
    });
  }

  function jumpFromUsage(entry: ContextEntry, turnId: string) {
    const { usageSession: session, composerOwner, preferences } = state;
    const current = () => {
      const cur = ref.current;
      if (!session || cur.board.activeSessionId !== session || cur.composerOwner !== composerOwner ||
          cur.preferences.activeTabId !== preferences.activeTabId || usageBlocked(cur) ||
          !cur.board.contextHistory.entries.includes(entry)) return null;
      const match = contextTurn(entry, cur.board.turns);
      return match?.id === turnId ? match : null;
    };
    if (!session || ref.current.usageSession !== session || !current()) return;
    usageFocus.current = null;
    update((s) => ({ ...s, usageSession: null }));
    deferShellFocus(scrollerRef.current, () => {
      const scroller = scrollerRef.current;
      if (!current() || !scroller || !canUseWorkbenchOverlay()) return;
      const text = loadedPromptLabel(ref.current.board.turns, turnId);
      if (!text) return;
      const cursor = scrollToPrompt(scroller, session, turnId);
      if (!cursor) return;
      promptCursor.current = cursor;
      const near = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2;
      scroller.focus({ preventScroll: true });
      update((s) => ({
        ...s, followLatest: near, showJump: !near,
        messageNavAnnouncement: { sessionId: session, turnId, text },
      }));
    });
  }

  function compactFromUsage() {
    const cur = ref.current;
    if (!cur.usageSession || cur.usageSession !== cur.board.activeSession?.id ||
        cur.board.activeSession.parent_id || cur.board.busy || cur.compacting ||
        cur.board.contextHistory.measurement.status !== 'measured' ||
        cur.board.contextHistory.measurement.model !== cur.board.modelId ||
        diagnosticsBlocked(cur)) return;
    closeUsage();
    void handleCompact();
  }

  function openDiagnostics(action: DiagnosticAction, anchor: HTMLElement | null, replay = false) {
    const cur = ref.current;
    if (cur.diagnostics || cur.paletteOpen || diagnosticsBlocked(cur) ||
        (action !== 'inspect' && !isTauri())) return;
    diagnosticsFocus.current = anchor;
    const capture = snapshotDiagnostics();
    update((s) => ({
      ...s, diagnostics: { action, capture, replay },
      projectMenuAnchor: null, sessionMenu: null, worktreeMenuAnchor: null,
    }));
  }

  function closeDiagnostics() {
    if (!ref.current.diagnostics) return;
    const anchor = diagnosticsFocus.current;
    diagnosticsFocus.current = null;
    update((s) => ({ ...s, diagnostics: null }));
    deferShellFocus(anchor, () => {
      const cur = ref.current;
      if (cur.diagnostics || cur.paletteOpen || diagnosticsBlocked(cur)) return;
      (anchor?.isConnected ? anchor : scrollerRef.current)?.focus({ preventScroll: true });
    });
  }

  async function runJobsRequest(review: SessionJobsReview) {
    if (!review.pending || ref.current.sessionJobs !== review || !jobsMounted.current) return;
    const receipt = review.pending.type === 'stop' ? review.pending.row.notification_id : null;
    if (receipt) pendingStops.current.add(receipt);
    const next = await requestJobSnapshot(review);
    if (receipt) pendingStops.current.delete(receipt);
    if (jobsMounted.current && ref.current.sessionJobs === review) {
      update((s) => ({ ...s, sessionJobs: next }));
    }
  }

  async function runJobCopy(review: SessionJobsReview) {
    if (ref.current.sessionJobs !== review || !jobsMounted.current) return;
    // Invoke the clipboard in the same stack as the final gesture. Neither
    // a read response nor a permission event ever initiates a write.
    const next = review.copy?.phase === 'writing' ? await writeJobCopy(review) : await checkJobCopy(review);
    const current = ref.current.sessionJobs;
    if (!jobsMounted.current || !current || current.copy !== review.copy) return;
    update((s) => ({ ...s, sessionJobs: next.copy?.phase === 'ready'
      ? { ...next, copyPermission: current.copyPermission } : next }));
  }

  function openSessionJobs(anchor: HTMLElement | null) {
    const cur = ref.current;
    const owner = jobsTarget(state);
    if (!owner || cur.sessionJobs || cur.paletteOpen || jobsBlocked(cur) ||
        !sameJobsOwner(owner, jobsTarget(cur))) return;
    jobsFocus.current = anchor;
    const review: SessionJobsReview = { owner, rows: [], pending: { type: 'list' } };
    update((s) => ({ ...s, sessionJobs: review, projectMenuAnchor: null, sessionMenu: null, worktreeMenuAnchor: null }));
    void runJobsRequest(review);
  }

  function chooseSessionJob(action: JobsAction) {
    const review = state.sessionJobs;
    const cur = ref.current;
    if (!review || cur.sessionJobs !== review || jobsBlocked(cur)) return;
    if (action.type === 'copy' || action.type === 'copy-now') {
      const dialog = document.querySelector('.session-jobs[aria-modal="true"]');
      if (!jobsMounted.current || !sameJobsOwner(review.owner, jobsTarget(cur)) || getContextMenuRequest() ||
          document.visibilityState !== 'visible' || !document.hasFocus() || !dialog ||
          (document.activeElement !== document.body && !dialog.contains(document.activeElement))) {
        revokeJobCopy();
        return;
      }
    }
    const next = chooseJobAction(review, action);
    if (!next) {
      if (action.type === 'copy-now') revokeJobCopy();
      return;
    }
    if ((action.type === 'stop' || action.type === 'confirm') && pendingStops.current.has(action.row.notification_id)) {
      update((s) => ({ ...s, sessionJobs: {
        owner: review.owner, rows: [], notice: 'A stop is already pending. Refresh to check the job.',
      } }));
      return;
    }
    update((s) => ({ ...s, sessionJobs: next }));
    if (next.pending) void runJobsRequest(next);
    else if (next.copy) void runJobCopy(next);
  }

  function closeSessionJobs() {
    const review = state.sessionJobs;
    if (!review || ref.current.sessionJobs !== review || currentPermission(ref.current.board.permissions)) return;
    const anchor = jobsFocus.current;
    jobsFocus.current = null;
    update((s) => ({ ...s, sessionJobs: null }));
    deferShellFocus(anchor, () => {
      if (!sameJobsOwner(review.owner, jobsTarget(ref.current)) || !canUseWorkbenchOverlay()) return;
      if (anchor?.isConnected) focusHeaderAction(anchor, jobsTrigger.current);
      else scrollerRef.current?.focus({ preventScroll: true });
    });
  }

  function openArtifacts(anchor: HTMLElement | null) {
    const cur = ref.current;
    const sessionId = cur.board.activeSessionId;
    if (!sessionId || cur.artifactLibrary || cur.paletteOpen || cur.resyncing || artifactsBlocked(cur)) return;
    artifactFocus.current = anchor;
    update((s) => ({
      ...s, artifactLibrary: { sessionId, workspace: cur.board.workspacePath },
      projectMenuAnchor: null, sessionMenu: null, worktreeMenuAnchor: null,
    }));
  }

  function closeArtifacts() {
    const origin = ref.current.artifactLibrary;
    if (!origin) return;
    const anchor = artifactFocus.current;
    artifactFocus.current = null;
    update((s) => ({ ...s, artifactLibrary: null }));
    deferShellFocus(anchor, () => {
      const cur = ref.current;
      if (artifactsBlocked(cur) || cur.board.activeSessionId !== origin.sessionId ||
          cur.board.workspacePath !== origin.workspace || !canUseWorkbenchOverlay()) return;
      (anchor?.isConnected ? anchor : scrollerRef.current)?.focus({ preventScroll: true });
    });
  }

  function openMessageNav(anchor: Element | null) {
    const cur = ref.current;
    const id = cur.board.activeSessionId;
    if (!id || !canUseWorkbenchOverlay() || cur.findOpen || cur.quickOpenOpen ||
        cur.fileViewerOpen || !cur.board.turns.some((turn) => turn.request && !turn.steerPending)) return;
    messageNavFocus.current = anchor instanceof HTMLElement ? anchor : null;
    update((s) => ({ ...s, messageNavSession: id, projectMenuAnchor: null, sessionMenu: null }));
  }

  function navigatePrompt(sessionId: string, target: string | -1 | 1) {
    const cur = ref.current;
    const scroller = scrollerRef.current;
    if (!scroller || sessionId !== cur.board.activeSessionId || !canUseWorkbenchOverlay()) return;
    const turnId = typeof target === 'string'
      ? target
      : adjacentPrompt(scroller, sessionId, promptCursor.current, target);
    if (turnId === undefined) return;
    if (turnId === null) {
      jumpToLatest();
      update((s) => ({ ...s, messageNavAnnouncement: { sessionId, text: 'Latest message' } }));
      return;
    }
    const text = loadedPromptLabel(cur.board.turns, turnId);
    if (!text) return;
    const cursor = scrollToPrompt(scroller, sessionId, turnId);
    if (!cursor) return;
    promptCursor.current = cursor;
    const near = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2;
    update((s) => ({
      ...s,
      followLatest: near,
      showJump: !near,
      messageNavAnnouncement: { sessionId, turnId, text },
    }));
  }

  function closeMessageNav(turnId?: string) {
    const id = ref.current.messageNavSession;
    if (!id) return;
    const anchor = messageNavFocus.current;
    messageNavFocus.current = null;
    update((s) => ({ ...s, messageNavSession: null }));
    const allowed = shellFocusGuard(anchor);
    requestAnimationFrame(() => {
      if (ref.current.board.activeSessionId !== id || !canUseWorkbenchOverlay()) return;
      if (allowed()) (anchor?.isConnected ? anchor : scrollerRef.current)?.focus({ preventScroll: true });
      if (turnId) navigatePrompt(id, turnId);
    });
  }

  /** Open the in-session find bar (⌘F / palette). */
  function openFind(target?: SearchTarget) {
    const cur = ref.current;
    if (cur.findOpen) {
      focusFindInput();
      return;
    }
    if (!canUseWorkbenchOverlay() || cur.quickOpenOpen || cur.fileViewerOpen) return;
    const active = document.activeElement;
    findReturnFocusRef.current =
      !target && active instanceof HTMLElement && active !== document.body ? active : null;
    update((s) => ({
      ...s,
      findOpen: true,
      findQuery: target?.query ?? '',
      findMessage: target?.messageId,
      followLatest: target ? false : s.followLatest,
      findIndex: 0,
      findTotal: 0,
      findRects: [],
      findPreviewRows: [],
      projectMenuAnchor: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
      sessionMenu: null,
    }));
  }

  /** Close find, clear all query state/highlights and restore prior focus. */
  function closeFind() {
    const cur = ref.current;
    if (!cur.findOpen) return;
    const anchor = findReturnFocusRef.current;
    findReturnFocusRef.current = null;
    update((s) => ({
      ...s,
      findOpen: false,
      findQuery: '',
      findMessage: undefined,
      findIndex: 0,
      findTotal: 0,
      findRects: [],
      findPreviewRows: [],
    }));
    restoreShellFocus(anchor);
  }

  function handleFindQuery(query: string) {
    update((s) => !s.findOpen || s.findQuery === query ? s : {
      ...s, findQuery: query, findMessage: undefined, findIndex: 0, findTotal: 0, findRects: [], findPreviewRows: [],
    });
  }

  function pickFindPreview(row: FindPreview) {
    update((s) => s.findOpen && s.preferences.findPreviews && s.findPreviewRows.includes(row)
      ? { ...s, findIndex: row.index } : s);
  }

  function stepFind(delta: 1 | -1) {
    const cur = ref.current;
    if (!cur.findOpen || cur.findTotal <= 0) return;
    const next = stepFindIndex(cur.findIndex, cur.findTotal, delta);
    if (next < 0) return;
    update((s) => (s.findOpen ? { ...s, findIndex: next } : s));
  }

  function editingSourceComment(): boolean {
    if (!document.querySelector('[data-source-editor]')) return false;
    pushToast('info', 'Save or cancel the comment first');
    return true;
  }

  /** Open the Quick Open modal (⌘P / palette). */
  function openQuickOpen(scope: QuickOpenScope = 'workspace', anchor?: HTMLElement) {
    const cur = ref.current;
    if (cur.quickOpenOpen) return;
    if (!canUseWorkbenchOverlay() || cur.findOpen || cur.workspaceBusy ||
        (cur.fileViewerOpen && editingSourceComment())) return;
    const active = anchor ?? document.activeElement;
    quickOpenReturnFocusRef.current =
      active instanceof HTMLElement && active !== document.body ? active : null;
    update((s) => ({
      ...s,
      quickOpenOpen: true, quickOpenScope: scope,
      projectMenuAnchor: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
      sessionMenu: null,
    }));
  }

  function closeQuickOpen(restoreFocus = true) {
    if (!ref.current.quickOpenOpen) return;
    const anchor = quickOpenReturnFocusRef.current;
    quickOpenReturnFocusRef.current = null;
    update((s) => ({ ...s, quickOpenOpen: false }));
    if (restoreFocus) restoreShellFocus(anchor);
  }

  function fileLinkAvailable(cur: AppState) {
    return cur.fileViewerOpen && cur.view === 'workbench' && !cur.quickOpenOpen && !settingsActionLocked(cur) &&
      !cur.paletteOpen && !cur.modelPickerOpen && !cur.mcpPickerOpen && !cur.messageNavSession &&
      !cur.usageSession && !cur.diagnostics && !cur.artifactLibrary && !cur.renameOpen &&
      !cur.deleteTarget && !cur.rewindTarget && !cur.moveTarget && cur.fast?.status !== 'confirming';
  }

  async function readViewerFile(path: string, workspace: string, diagnosticWorkspace?: string) {
    if (diagnosticWorkspace === undefined) return readViewerSnapshot(path, workspace);
    if (diagnosticWorkspace !== workspace) throw new Error('Source unavailable.');
    const file = await readDiagnosticFile(path, diagnosticWorkspace);
    if (!await diagnosticSource(file, path)) throw new Error('Source unavailable.');
    return file;
  }

  // Validate source-only links before creating a viewer tab. Tool diffs and
  // diagnostics share the project guard and the same file watcher race.
  async function openBoundSource(
    workspace: string,
    location: { path: string; line?: number; column?: number; endLine?: number },
    anchor: HTMLElement,
    available: () => boolean,
    issue?: DiagnosticTarget,
  ) {
    // Safari leaves pointer-activated buttons unfocused. Establish a return
    // target and never move a later edit or a replacement issue into the viewer.
    anchor.focus({ preventScroll: true });
    if (document.activeElement !== anchor || !available()) return;
    const token = ++fileViewerRequestRef.current;
    const pending = { workspace, path: location.path, changed: false };
    pendingSource.current = pending;
    const current = () => token === fileViewerRequestRef.current && available() &&
      document.activeElement === anchor && document.hasFocus();
    try {
      const preview = await readDiagnosticFile(location.path, workspace);
      if (!current()) return;
      const valid = await diagnosticSource(preview, location.path, issue?.row);
      if (!current()) return;
      if (pending.changed || !valid) {
        pushToast('warning', 'That source location is unavailable. The file may have changed.');
        return;
      }
      fileViewerReturnFocusRef.current = anchor;
      void loadFileViewer(location.path, location.line, undefined, {
        preview, column: location.column, endLine: location.endLine, diagnosticWorkspace: workspace,
      });
    } catch {
      if (current()) pushToast('warning', 'Could not open that source file in this project.');
    } finally {
      if (pendingSource.current === pending) pendingSource.current = null;
    }
  }

  async function loadFileViewer(
    path: string, line?: number, changedTabs?: FileTabs,
    { heading, endLine, column, preview, diagnosticWorkspace }: {
      heading?: string; endLine?: number; column?: number; preview?: WorkspaceFileContent; diagnosticWorkspace?: string;
    } = {},
  ) {
    const cur = ref.current;
    if (cur.workspaceBusy || cur.pendingSessionId !== null || cur.phase !== 'ready' ||
        cur.view !== 'workbench') return;
    if (!validTabPath(path)) {
      pushToast('warning', 'Choose a valid path inside this workspace.');
      return;
    }
    const tabs = changedTabs ?? changeFileTabs(filesForBoard(cur.fileTabs, cur.board), { type: 'open', path });
    const jump = heading && !line ? {
      heading, tabs, tab: cur.preferences.activeTabId, owner: cur.composerOwner, watch: cur.fileViewerWatch.seq, file: null,
    } : undefined;
    watchSchedulerRef.current?.cancelViewer();
    const token = ++fileViewerRequestRef.current;
    const current = () => token === fileViewerRequestRef.current && ref.current.fileViewerOpen &&
      ref.current.fileViewerPath === path && sameFileOwner(cur, ref.current);
    update((s) => ({
      ...s,
      fileTabs: putFileTabs(s.fileTabs, tabs),
      fileViewerOpen: true,
      fileViewerPath: path,
      fileViewerLine: line,
      fileViewerColumn: column,
      fileViewerDiagnosticWorkspace: diagnosticWorkspace,
      fileViewerEndLine: endLine,
      fileViewerHeading: jump,
      fileViewerLoading: !preview,
      fileViewerError: null,
      fileViewerFile: preview ?? null,
    }));
    if (preview) return;
    try {
      const file = await readViewerFile(path, cur.board.workspacePath, diagnosticWorkspace);
      if (!current()) return;
      update((s) => ({
        ...s,
        fileViewerHeading: jump && s.fileViewerHeading === jump ? { ...jump, file } : undefined,
        fileViewerLoading: false,
        fileViewerFile: file,
        fileViewerError: null,
      }));
    } catch (reason) {
      if (!current()) return;
      update((s) => ({
        ...s,
        fileViewerLoading: false,
        fileViewerFile: null,
        fileViewerError: diagnosticWorkspace ? 'Could not open that source file in this project.' : describeError(reason),
      }));
    }
  }

  function fileTabsCurrent(cur: AppState) {
    return cur.fileViewerOpen && !cur.quickOpenOpen && !cur.workspaceBusy && cur.pendingSessionId === null &&
      state.fileViewerPath === cur.fileViewerPath && state.fileTabs === cur.fileTabs && sameFileOwner(state, cur);
  }

  function handleFileTabAction(action: FileTabAction) {
    const cur = ref.current;
    if (!fileTabsCurrent(cur)) return;
    const before = filesForBoard(cur.fileTabs, cur.board);
    const after = changeFileTabs(before, action);
    if (before === after || (after.active !== before.active && editingSourceComment())) return;
    if (after.active !== null && after.active !== cur.fileViewerPath) {
      void loadFileViewer(after.active, undefined, after);
      return;
    }
    update((s) => ({ ...s, fileTabs: putFileTabs(s.fileTabs, after) }));
    if (after.active === null) closeFileViewer();
  }

  function quickOpenCurrent() {
    const cur = ref.current;
    return cur.quickOpenOpen && !cur.workspaceBusy && !cur.navigating && !cur.resyncing &&
      cur.pendingSessionId === null && state.fileTabs === cur.fileTabs && sameFileOwner(state, cur);
  }

  /** A nested picker returns to the viewer. The viewer retains its original shell anchor. */
  function handleQuickOpenChoose(match: Pick<WorkspaceFileMatch, 'path'>, line?: number, scope?: TabScope, column?: number) {
    if (!quickOpenCurrent()) return;
    if (scope && !(scope === 'open' ? openFiles.paths : openFiles.closed).includes(match.path)) return;
    if (ref.current.fileViewerOpen && match.path === ref.current.fileViewerPath &&
        !ref.current.fileViewerError && line === undefined) {
      closeQuickOpen(true);
      return;
    }
    const prior = quickOpenReturnFocusRef.current;
    quickOpenReturnFocusRef.current = null;
    if (!ref.current.fileViewerOpen) fileViewerReturnFocusRef.current = prior;
    update((s) => ({ ...s, quickOpenOpen: false }));
    void loadFileViewer(match.path, line, undefined, { column });
  }

  /**
   * T69: pick a palette Files result — close the palette, bring the workbench
   * forward (the palette is app-wide, the viewer lives in the main panel) and
   * open the same read-only FileViewer Quick Open uses.
   */
  function handlePaletteOpenFile(path: string, line?: number, column?: number) {
    if (!ref.current.paletteOpen || !sameFileOwner(state, ref.current)) return;
    const anchor = paletteReturnFocusRef.current;
    paletteReturnFocusRef.current = null;
    fileViewerReturnFocusRef.current = anchor;
    closePalette(false);
    update((s) => ({ ...s, view: 'workbench', setupReconfigure: false }));
    void loadFileViewer(path, line, undefined, { column });
  }

  const openTerminalWebLink = useCallback(async (raw: string, link: TerminalWebLink) => {
    const { anchor, id, workspace } = link;
    const { board, composerOwner, preferences } = ref.current;
    const chat = terminalChat(board.activeSession);
    const tab = preferences.activeTabId;
    const available = (transferred: boolean) => {
      const cur = ref.current;
      return cur.terminalOpen && anchor.isConnected && cur.composerOwner === composerOwner &&
        cur.preferences.activeTabId === tab && cur.board.workspacePath === workspace &&
        cur.board.activeSessionId === (chat?.sessionId ?? null) &&
        cur.board.activeSession?.created_at === chat?.createdAt &&
        workbenchInputAvailable(cur) && !getContextMenuRequest() && link.current(transferred);
    };
    if (!publicTerminalAddress(raw) || document.activeElement !== anchor || !available(false)) return;
    for (const toast of ref.current.toasts) {
      if (toast.action?.terminalLink) dismissToast(toast.id);
    }
    try {
      await openExternalUrl(raw);
      return;
    } catch {
      if (document.activeElement !== anchor || !available(false)) return;
    }
    const target = terminalBrowserDestination(raw);
    if (!target) {
      pushToast('warning', 'Could not open this external link.');
      return;
    }
    // Do not auto-navigate on a failed shell launch. The review is bound
    // to this exact rendered URL and one direct focus transfer to its button.
    const duration = 10_000;
    const deadline = performance.now() + duration;
    let used = false;
    const current = (): boolean => {
      const focused = document.activeElement;
      const button = focused instanceof HTMLElement && focused.dataset.terminalLink === String(ticket);
      return !used && performance.now() < deadline && (button || focused === anchor) && available(button);
    };
    const ticket = pushToast('warning', 'Could not open ' + target.host + ' in the system browser.', {
      duration,
      action: {
        label: 'View in Browser',
        ariaLabel: 'Open ' + target.host + ' in a new Browser tab',
        terminalLink: { anchor, current },
        onClick: () => {
          if (!ref.current.toasts.some(toast => toast.id === ticket)) return;
          const ready = current() && terminalBrowserDestination(raw)?.url === target.url;
          used = true;
          const transferred = document.activeElement !== anchor;
          dismissToast(ticket);
          if (!ready) return;
          if (transferred) anchor.focus({ preventScroll: true });
          const live = () => document.activeElement === anchor && available(transferred);
          if (!live()) return;
          void openTerminalBrowserLink(target.url, id, workspace, chat).then(() => {
            if (live()) openBrowser(anchor);
          }, () => {
            if (live()) pushToast('warning', 'Could not open the terminal link. Check the address and try again.');
          });
        },
      },
    });
  }, []);

  useLayoutEffect(() => {
    for (const toast of state.toasts) {
      if (toast.action?.terminalLink && !toast.action.terminalLink.current()) dismissToast(toast.id);
    }
  });

  // Do not add unverified terminal text to tabs or persist it as file
  // history. The native read returns the guarded workspace-relative path.
  const openTerminalFile = useCallback(async (
    location: TerminalLocation, owner: TerminalFileLink, live: () => boolean,
  ) => {
    const origin = ref.current;
    const available = () => {
      const cur = ref.current;
      return live() && cur.terminalOpen && workbenchInputAvailable(cur) && !getContextMenuRequest() &&
        cur.board.workspacePath === owner.workspace && cur.composerOwner === origin.composerOwner &&
        sameComposerOrigin(origin.board, cur.board);
    };
    if (!available()) return;
    const token = ++fileViewerRequestRef.current;
    const anchor = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const current = () => token === fileViewerRequestRef.current && available() && document.activeElement === anchor;
    try {
      const preview = await readWorkspaceFile(location.path, owner);
      if (!current()) return;
      if (!validTabPath(preview.path)) throw new Error('Invalid terminal path');
      fileViewerReturnFocusRef.current = anchor;
      void loadFileViewer(preview.path, location.line, undefined, { preview, column: location.column });
    } catch {
      if (current()) pushToast('warning', 'Could not open that file in this project.');
    }
  }, []);

  function retryFileViewer() {
    const cur = ref.current;
    if (!cur.fileViewerOpen || cur.fileViewerLoading || !cur.fileViewerError ||
        cur.fileViewerPath !== state.fileViewerPath || !sameFileOwner(cur, state)) return;
    // Retry reopens a path. A reappearing file may have been replaced
    // since the original link, terminal location or diagnostic was shown.
    void loadFileViewer(cur.fileViewerPath, undefined, undefined, {
      diagnosticWorkspace: cur.fileViewerDiagnosticWorkspace,
    });
  }

  /**
   * T83 live refresh: re-read the open FileViewer file in place without
   * clearing the current snapshot (so the preview doesn't flash empty and the
   * Preview/Source choice survives). Shares `fileViewerRequestRef` with
   * load/switch/close so a stale refresh can never overwrite a newer file, and
   * returns the fresh snapshot so the viewer can rebase its stat poll at once.
   */
  async function refreshFileViewer(): Promise<WorkspaceFileContent | 'keep-draft' | null> {
    const cur = ref.current;
    const path = cur.fileViewerPath;
    if (!cur.fileViewerOpen || path.length === 0) return null;
    const diagnosticWorkspace = cur.fileViewerDiagnosticWorkspace;
    const token = ++fileViewerRequestRef.current;
    // Check on completion. A user can start or cancel an edit during the
    // read, even when it came from the watcher instead of Refresh.
    const hasDraft = () => cur.fileViewerFile?.path === path && !cur.fileViewerFile.binary &&
      cur.fileViewerFile === ref.current.fileViewerFile &&
      !!document.querySelector('.file-viewer-panel [data-source-editor]');
    try {
      const file = await readViewerFile(path, cur.board.workspacePath, diagnosticWorkspace);
      if (
        token !== fileViewerRequestRef.current ||
        !ref.current.fileViewerOpen ||
        ref.current.fileViewerPath !== path || !sameFileOwner(cur, ref.current)
      ) {
        return null;
      }
      if (hasDraft() && (file.path !== path || file.binary !== false ||
        file.office !== undefined || typeof file.content !== 'string')) return 'keep-draft';
      update((s) => ({
        ...s,
        fileViewerLoading: false,
        fileViewerFile: file,
        fileViewerError: null,
      }));
      return file;
    } catch (reason) {
      if (
        token !== fileViewerRequestRef.current ||
        !ref.current.fileViewerOpen ||
        ref.current.fileViewerPath !== path || !sameFileOwner(cur, ref.current)
      ) {
        return null;
      }
      if (hasDraft()) return 'keep-draft';
      update((s) => ({
        ...s,
        fileViewerLoading: false,
        fileViewerFile: null,
        fileViewerError: diagnosticWorkspace ? 'Could not open that source file in this project.' : describeError(reason),
      }));
      return null;
    }
  }

  function closeFileViewer(restoreFocus = true) {
    if (!ref.current.fileViewerOpen || editingSourceComment()) return;
    watchSchedulerRef.current?.cancelViewer();
    fileViewerRequestRef.current += 1;
    const anchor = fileViewerReturnFocusRef.current;
    fileViewerReturnFocusRef.current = null;
    update((s) => ({
      ...s,
      fileViewerOpen: false,
      fileViewerPath: '',
      fileViewerLine: undefined,
      fileViewerColumn: undefined,
      fileViewerDiagnosticWorkspace: undefined,
      fileViewerEndLine: undefined,
      fileViewerFile: null,
      fileViewerLoading: false,
      fileViewerError: null,
    }));
    if (restoreFocus) restoreShellFocus(anchor);
  }

  function openModelPicker(returnFocus?: HTMLElement) {
    const cur = ref.current;
    if (cur.modelPickerOpen) return;
    const blocked = pickerBlocked(cur.view === 'workbench' ? cur : { ...cur, view: 'workbench' });
    if (blocked) {
      pushToast('info', blocked);
      return;
    }
    const active = returnFocus ?? document.activeElement;
    dismissModelNotice();
    modelPickerReturnFocusRef.current =
      active instanceof HTMLElement && active !== document.body ? active : null;
    update((s) => ({
      ...s,
      view: 'workbench',
      setupReconfigure: false,
      modelPickerOpen: true,
      projectMenuAnchor: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
      sessionMenu: null,
      paletteOpen: false,
    }));
  }

  /** Close the model picker; restore the remembered focus on dismiss (not on select). */
  function closeModelPicker(restoreFocus = true) {
    if (!ref.current.modelPickerOpen) return;
    const anchor = modelPickerReturnFocusRef.current;
    modelPickerReturnFocusRef.current = null;
    update((s) => ({ ...s, modelPickerOpen: false }));
    if (!restoreFocus) return;
    deferShellFocus(anchor, () => {
      if (anchor && anchor.isConnected && !anchor.closest('[inert]')) {
        anchor.focus();
        return;
      }
      // The previously focused element was unmounted (e.g. opened with mod+k
      // from Home/Search/Settings): fall back to focusing the composer.
      update((s) => ({ ...s, focusSignal: s.focusSignal + 1 }));
    });
  }

  /** Picking a model closes the dialog and runs the existing `set_model` flow. */
  function handleModelPickerSelect(modelId: string, search?: PickerSearch) {
    const cur = ref.current;
    if (!cur.modelPickerOpen || state.selectionRevision !== cur.selectionRevision || pickerBlocked(cur)) return;
    const shown = state.board.models.find((entry) => entry.id === modelId);
    if (!shown || cur.preferences.hiddenModels.includes(modelId) ||
        cur.board.models.find((entry) => entry.id === modelId)?.provider !== shown.provider) return;
    closeModelPicker(true);
    void changeSelection({ kind: 'model', model: modelId, provider: shown.provider }, cur.selectionRevision,
      undefined, search);
  }

  function currentModelSetup() {
    const cur = ref.current;
    return isTauri() && cur.modelPickerOpen && !pickerBlocked(cur) && !cur.setupReconfigure &&
      cur.selectionRevision === state.selectionRevision && samePickerDraft(state, cur) &&
      cur.preferences.hiddenModels === state.preferences.hiddenModels;
  }

  function commitModelSetup(review: ModelSetupReview, search: PickerSearch, apiKey?: string) {
    const cur = ref.current;
    const { model_id: model, provider } = review;
    if (!currentModelSetup() || providerSetupBusy(cur) || cur.preferences.hiddenModels.includes(model) ||
        model !== search.cursor.id || provider !== search.cursor.provider ||
        cur.board.models.filter((row) => row.id === model).length !== 1 ||
        cur.board.models.find((row) => row.id === model)?.provider !== provider) return false;
    closeModelPicker(true);
    return changeSelection({ kind: 'model', model, provider }, cur.selectionRevision,
      undefined, search, { reviewId: review.review_id, apiKey });
  }

  /** Footer: Manage models → Settings → Models. */
  function handleModelPickerManage() {
    closeModelPicker(false);
    openSettingsView('models');
  }

  /** Footer: Connect provider → Settings → Providers. */
  function handleModelPickerConnect() {
    closeModelPicker(false);
    openSettingsView('providers');
  }

  const mcpPickerFocus = useRef<HTMLElement | null>(null);

  function openMcpPicker(anchor: HTMLElement | null) {
    if (navigationLocked(ref.current)) return;
    mcpPickerFocus.current = anchor;
    update((s) => ({ ...s, mcpPickerOpen: true }));
    void refreshSettingsOverview();
  }

  function closeMcpPicker(manage = false) {
    const anchor = mcpPickerFocus.current;
    mcpPickerFocus.current = null;
    update((s) => ({ ...s, mcpPickerOpen: false }));
    if (manage) openSettingsView('mcp');
    else restoreShellFocus(anchor);
  }

  function fastBlocked(cur: AppState, fromSlash = false): string | undefined {
    const unavailable = fastUnavailable(cur);
    if (unavailable) return unavailable;
    if (cur.resyncing || cur.modelPickerOpen || cur.quickOpenOpen || cur.fileViewerOpen ||
        cur.artifactLibrary || cur.messageNavSession || cur.mcpPickerOpen || cur.renameOpen ||
        drainingRef.current || sendInFlightRef.current || mcpPromptBusyRef.current) {
      return 'Wait for this chat to become idle';
    }
    if (!fromSlash && !cur.fast && cur.draft.trimStart().startsWith('/')) {
      return 'Fast mode is only available for direct messages';
    }
  }

  function clearFast() {
    update((s) => s.fast ? { ...s, fast: null } : s);
  }

  function finishFastChoice(choice: FastChoice | null, accepted: boolean) {
    const cur = ref.current;
    if (choice?.status !== 'confirming' || choice !== cur.fast) return;
    const valid = accepted && !fastBlocked(cur) && !cur.draft.trimStart().startsWith('/') &&
      sameFastTarget(choice.target, fastTarget(cur.board));
    update((s) => ({
      ...s, fast: valid ? { status: 'armed', target: choice.target } : null,
      focusSignal: s.focusSignal + 1,
    }));
    if (accepted && !valid) pushToast('info', 'Fast mode was not applied. Review the current chat and try again.');
  }

  const toggleFast = useCallback((fromSlash = false) => {
    const cur = ref.current;
    if (cur.fast?.status === 'confirming' || cur.paletteOpen) return;
    const target = fastTarget(cur.board);
    if (!target) return;
    const blocked = fastBlocked(cur, fromSlash);
    if (blocked) {
      pushToast('info', blocked);
      return;
    }
    if (fromSlash) persistDraftForSession(cur.board.activeSessionId, '');
    update((s) => ({
      ...s, fast: s.fast ? null : { status: 'confirming', target },
      ...(fromSlash ? { draft: '', historyCursor: null, historyDraft: '' } : {}),
      focusSignal: s.fast ? s.focusSignal + 1 : s.focusSignal,
      sessionMenu: null, projectMenuAnchor: null, worktreeMenuAnchor: null,
    }));
  }, [update]);

  function shellModeBlocked(cur: AppState): string | undefined {
    if (cur.view !== 'workbench' || !cur.board.activeSession || workerParentId(cur.board) !== null ||
        cur.board.mode !== 'build' || cur.board.activeSession.mode !== 'build') {
      return 'Open a primary Build chat first';
    }
    if (runningSessionIdsOf(cur.board).length) return 'Wait for workspace turns to finish';
    if (navigationLocked(cur) || cur.board.busy || cur.board.cancelling ||
        cur.questions.pending.length || cur.secretRequests.pending.length ||
        drainingRef.current || sendInFlightRef.current) return 'Wait for this chat to become idle';
  }

  const enterShell = useCallback(() => {
    if (shellModeBlocked(ref.current)) return false;
    update((s) => ({ ...s, shellMode: true, focusSignal: s.focusSignal + 1 }));
    return true;
  }, [update]);

  function exitShell() {
    update((s) => ({ ...s, shellMode: false, focusSignal: s.focusSignal + 1 }));
  }

  function attachFileBlocked(cur: AppState) {
    return navigationLocked(cur) || cur.view !== 'workbench' || cur.shellMode ||
      workerParentId(cur.board) !== null || cur.questions.pending.length > 0 ||
      cur.secretRequests.pending.length > 0;
  }

  function referenceBlocked(cur: AppState): string | undefined {
    if (cur.paletteReference?.phase === 'menu') return;
    if (cur.view !== 'workbench' || cur.shellMode || workerParentId(cur.board) !== null) return 'Open a primary chat';
    if (isPrivateCommand(cur.draft)) return 'Finish the local command first';
    if (editingQuoteComment(cur.quotes)) return 'Finish the comment first';
    if (cur.pendingAttachments.length >= MAX_ATTACHMENT_COUNT) return 'Remove an attachment first';
    if (cur.attachmentRead) return 'Finish the current attachment first';
    return 'Reopen commands when the chat is ready';
  }

  function settingsActionLocked(cur: AppState) {
    return navigationLocked(cur) || !!cur.questions.pending.length || !!cur.secretRequests.pending.length;
  }

  function revealPaletteSetting(setting: SettingHit) {
    const cur = ref.current;
    if (!cur.paletteOpen || settingsActionLocked(cur) || !sameComposerOrigin(state.board, cur.board)) return;
    closePalette(false);
    openSettingsView(setting.tab, setting);
  }

  function runPaletteCommand(id: PaletteCommandId) {
    const cur = ref.current;
    switch (id) {
      case 'import-session':
      case 'import-opencode':
      case 'import-opencode-files': {
        if (!cur.paletteOpen || !state.paletteOpen || state.composerRevision !== cur.composerRevision ||
            state.preferences.activeTabId !== cur.preferences.activeTabId ||
            importBlockReason({ ...cur, paletteOpen: false })) return;
        const anchor = paletteReturnFocusRef.current;
        closePalette(false);
        void handleImportSession(id === 'import-session' ? 'session' : id === 'import-opencode' ? 'text' : 'files', anchor);
        return;
      }
      case 'attach-reference': {
        const target = cur.paletteReference;
        if (!isTauri() || !cur.paletteOpen || target?.phase !== 'menu' || target !== state.paletteReference ||
            !primaryComposerAvailable({ ...cur, paletteOpen: false })) return;
        paletteReturnFocusRef.current = null;
        update((s) => ({ ...s, paletteOpen: false, paletteReference: { ...target, phase: 'launch' } }));
        return;
      }
      case 'show-working-plan': {
        if (!cur.paletteOpen || state.composerOwner !== cur.composerOwner ||
            state.preferences.activeTabId !== cur.preferences.activeTabId ||
            !sameComposerOrigin(state.board, cur.board) || workingPlanBlocked(cur)) return;
        const anchor = paletteReturnFocusRef.current;
        closePalette(false);
        showWorkingPlan(anchor);
        return;
      }
      case 'chat-window': return void launchChatWindow('palette');
      case 'reopen-window': return void recoverChatWindow();
      case 'open-project': return switchPalette('quick');
      case 'search-commands': return switchPalette('commands');
      case 'select-project': return switchPalette('projects');
      case 'workspace-auto-accept':
        openWorkspaceAccess(true);
        return;
      case 'select-draft-workspace':
      case 'choose-draft-branch':
        openDraftWorktree(id === 'select-draft-workspace' ? 'location' : 'branch', true);
        return;
      case 'worker-sessions': return browseWorkers();
      case 'worker-parent': return openWorker(family.parent);
      case 'worker-root': return openWorker(family.root);
      case 'worker-previous': return openWorker(family.previous);
      case 'worker-next': return openWorker(family.next);
      case 'archived-sessions': return switchPalette('archived');
      case 'undo-tab-section':
      case 'redo-tab-section': {
        const offer = id === 'undo-tab-section' ? sectionUndo : sectionRedo;
        if (!offer || !cur.paletteOpen || settingsActionLocked(cur)) return;
        const anchor = paletteReturnFocusRef.current;
        closePalette(true);
        replaySections(offer, anchor);
        return;
      }
      case 'snoozed-tabs': {
        if (!cur.paletteOpen || settingsActionLocked(cur)) return;
        const anchor = paletteReturnFocusRef.current;
        closePalette(false);
        showSnoozedTabs(anchor);
        return;
      }
      case 'search-closed-tabs': return switchPalette('closed');
    }
    const paletteAnchor = paletteReturnFocusRef.current;
    paletteReturnFocusRef.current = null;
    closePalette(false);
    const slot = slotForAction(id);
    if (slot) {
      applyModelPreset(slot);
      return;
    }
    switch (id) {
      case 'go-back':
      case 'go-forward':
        void navigateHistory(id === 'go-back' ? 'back' : 'forward');
        return;
      case 'manage-mcp':
        openMcpPicker(paletteAnchor);
        return;
      case 'manage-providers':
        openSettingsView('providers');
        return;
      case 'jump-message':
        openMessageNav(paletteAnchor);
        return;
      case 'previous-message':
      case 'next-message':
        if (cur.board.activeSessionId) {
          navigatePrompt(cur.board.activeSessionId, id === 'previous-message' ? -1 : 1);
          restoreShellFocus(paletteAnchor);
        }
        return;
      case 'find-in-session': {
        findReturnFocusRef.current = paletteAnchor;
        update((s) => ({
          ...s,
          findOpen: true,
          findQuery: '',
          findIndex: 0,
          findTotal: 0,
          findRects: [],
          findPreviewRows: [],
        }));
        return;
      }
      case 'open-file': {
        quickOpenReturnFocusRef.current = paletteAnchor;
        update((s) => ({ ...s, view: 'workbench', quickOpenOpen: true, quickOpenScope: 'workspace' }));
        return;
      }
      case 'new-session':
        if (cur.pendingSessionId !== null || cur.resyncing) {
          pushToast('info', 'Another session change is in progress; try again in a moment.');
          return;
        }
        void handleNewSession();
        return;
      case 'home':
        handleOpenHome();
        return;
      case 'search-sessions':
        handleOpenSearch('');
        return;
      case 'previous-session':
      case 'next-session': {
        const target = adjacentSessionId(
          filterVisibleSessions(cur.board.sessions, cur.sessionUi, cur.board.activeSessionId, cur.pendingDelete?.hiddenIds),
          workerFamilyFor(cur).rows[0]?.rootId ?? cur.board.activeSessionId,
          id === 'previous-session' ? 'previous' : 'next',
          cur.sessionUi.pinned,
        );
        if (target === null || target === cur.board.activeSessionId) return;
        void handleSelectSession(target, { focusComposer: false });
        return;
      }
      case 'previous-unseen':
      case 'next-unseen':
        navigateUnseen(id === 'previous-unseen' ? 'previous' : 'next');
        return;
      case 'open-folder':
        if (!navigationLocked(cur) && !cur.board.busy) openWorkspaceDialog();
        return;
      case 'copy-session-id':
        if (cur.board.activeSessionId) {
          void copySessionValue(cur.board.activeSessionId, 'Session ID copied.', 'Could not copy the session ID to the clipboard.');
        }
        break;
      case 'copy-project':
        if (cur.board.workspacePath) {
          void copySessionValue(cur.board.workspacePath, 'Project path copied.', 'Could not copy the project path to the clipboard.');
        }
        break;
      case 'archive-session':
      case 'unarchive-session': {
        const active = cur.board.activeSession;
        if (active && active.parent_id === null && !navigationLocked(cur) &&
            isSessionArchived(cur.sessionUi, active.id) === (id === 'unarchive-session')) {
          handleToggleArchived(active.id);
        }
        break;
      }
      case 'move-session':
        if (cur.board.activeSession && !cur.board.activeSession.parent_id) {
          openMoveDialog(cur.board.activeSession.id, sessionTitle(cur.board.activeSession));
        }
        return;
      case 'toggle-sidebar':
        toggleSidebar();
        break;
      case 'previous-tab':
      case 'next-tab':
        cycleOpenTabs(id === 'next-tab' ? 1 : -1);
        return;
      case 'close-session-tab':
        if (cur.paletteOpen) closeActiveSessionTab();
        return;
      case 'reopen-tab':
        void reopenClosedTab();
        return;
      case 'zoom-in':
      case 'zoom-out':
      case 'zoom-reset':
        stepZoom(id === 'zoom-reset' ? 0 : id === 'zoom-in' ? 1 : -1);
        break;
      case 'cycle-text-rendering': {
        if (!cur.paletteOpen || settingsActionLocked(cur)) return;
        const { next } = resolveTextRendering(cur.preferences.textRendering);
        if (!next) return;
        updatePreferences({ textRendering: next.id });
        pushToast('info', 'Text rendering · ' + next.label);
        break;
      }
      case 'manage-goal':
        if (cur.paletteOpen) showGoal(paletteAnchor);
        return;
      case 'side-question':
        if (cur.paletteOpen) showSideQuestion(paletteAnchor);
        return;
      case 'view-context-usage':
        if (cur.paletteOpen) openUsage(paletteAnchor);
        return;
      case 'workspace-stats':
        if (cur.paletteOpen) showWorkspaceStats(paletteAnchor);
        return;
      case 'session-jobs':
        if (cur.paletteOpen) openSessionJobs(paletteAnchor);
        return;
      case 'open-artifacts':
        openArtifacts(paletteAnchor);
        return;
      case 'inspect-diagnostics':
      case 'open-diagnostics':
      case 'save-diagnostics':
        if (cur.paletteOpen) openDiagnostics(
          id === 'open-diagnostics' ? 'open' : id === 'save-diagnostics' ? 'save' : 'inspect',
          paletteAnchor,
        );
        return;
      case 'cycle-agent':
      case 'reverse-cycle-agent':
        cycleAgent(id === 'reverse-cycle-agent');
        break;
      case 'attach-file':
        if (!attachFileBlocked(cur)) void attachFileRef.current?.();
        return;
      case 'stop-prompt':
        void handleCancel();
        break;
      case 'background-shells':
        void moveShellsToBackground(shellTarget(cur));
        break;
      case 'toggle-auto-accept':
        toggleAutoAcceptPermissions();
        break;
      case 'manage-secrets':
        openSettingsView('secrets');
        return;
      case 'settings':
        handleOpenSettings();
        return;
      case 'settings-window':
        void popOutSettings();
        return;
      case 'rename-session':
        handleOpenRename();
        return;
      case 'generate-title':
        handleOpenRename(true);
        return;
      case 'export-session':
        void handleExportSession();
        return;
      case 'save-session-export':
      case 'save-session-markdown':
        void handleSaveSessionExport(id === 'save-session-markdown' ? 'markdown' : 'json');
        return;
      case 'fork-session': {
        const target = cur.board.activeSessionId;
        if (target !== null) void handleForkSession(target);
        return;
      }
      case 'delete-session': {
        void handleOpenDelete(cur.board.activeSessionId);
        return;
      }
      case 'undo':
        if (cur.board.busy || cur.undoing) return;
        update((s) => ({ ...s, view: 'workbench' }));
        void handleUndo();
        return;
      case 'redo':
        if (cur.board.busy || cur.redoing) return;
        update((s) => ({ ...s, view: 'workbench' }));
        void handleRedo();
        return;
      case 'toggle-inspector':
        toggleInspector(paletteAnchor);
        return;
      case 'browser':
        openBrowser(paletteAnchor);
        return;
      case 'toggle-files':
        toggleFilesPanel(paletteAnchor);
        return;
      case 'review': {
        openReview(paletteAnchor);
        return;
      }
      case 'toggle-terminal':
        toggleTerminalPanel(paletteAnchor);
        return;
      case 'new-terminal':
        if (cur.paletteOpen && sameComposerOrigin(state.board, cur.board)) newTerminalPanel(paletteAnchor);
        return;
      case 'compact':
        update((s) => ({ ...s, view: 'workbench' }));
        void handleCompact();
        return;
      case 'open-model':
        openModelPicker();
        return;
      case 'cycle-variant':
        cycleReasoningVariant();
        return;
      case 'fast-mode':
      case 'cycle-speed':
        toggleFast();
        return;
      case 'prompt-mode-toggle':
      case 'prompt-mode-normal':
      case 'prompt-mode-shell':
        if (id === 'prompt-mode-normal' || (id === 'prompt-mode-toggle' && cur.shellMode)) exitShell();
        else enterShell();
        return;
      case 'focus-composer':
        update((s) => ({
          ...s,
          view: 'workbench',
          setupReconfigure: false,
          focusSignal: s.focusSignal + 1,
        }));
        return;
      default:
        return;
    }
    restoreShellFocus(paletteAnchor);
  }

  function titleGenerationBlocked(cur: AppState): string | undefined {
    if (!cur.board.activeSession || workerParentId(cur.board) !== null) return 'Open a primary chat';
    if (navigationLocked(cur) || cur.board.busy) return 'Wait for the chat to become idle';
    if (!cur.board.turns.some((turn) => turn.request && !turn.steerPending)) return 'Send a prompt first';
  }

  function renameTarget(cur: AppState): TitleTarget | null {
    const session = cur.board.activeSession;
    if (!session || cur.renameBusy || cur.renameOpen || !cur.board.activeSessionId ||
        cur.phase !== 'ready' || settingsActionLocked(cur) || selectionDisabledReason(cur.board) ||
        workerParentId(cur.board) !== null || sendInFlightRef.current) return null;
    return { session_id: session.id, workspace: cur.board.workspacePath, title: session.title };
  }

  function handleOpenRename(suggest = false) {
    const cur = ref.current;
    if (suggest && titleGenerationBlocked(cur)) return;
    const target = renameTarget(cur);
    if (!target) {
      pushToast('info', 'Open an idle primary chat before renaming.');
      return;
    }
    update((s) => ({
      ...s, paletteOpen: false, renameOpen: true, renameTarget: target,
      renameSuggest: suggest, renameBusy: false, renameError: null,
      projectMenuAnchor: null, sessionMenu: null,
    }));
  }

  function closeRename(target: TitleTarget | null) {
    if (ref.current.renameBusy || ref.current.renameTarget !== target) return;
    update((s) => ({
      ...s, renameOpen: false, renameTarget: null, renameSuggest: false,
      renameError: null, focusSignal: s.focusSignal + 1,
    }));
  }

  // The same title/owner compare-and-swap protects the plain dialog,
  // generated suggestions and an inline /rename. Never replace the transcript
  // or a later title with a snapshot that completed in the background.
  async function submitRename(title: string, target: TitleTarget | null, inline?: AppState) {
    const cur = ref.current;
    if (!target || cur.renameBusy || !ownsRename(cur, target) ||
        (inline ? cur !== inline : !cur.renameOpen || cur.renameTarget !== target)) return;
    const problem = validateSessionTitle(title) ?? unsafeTitle(title);
    if (problem) {
      if (inline) pushToast('info', problem);
      else update((s) => ({ ...s, renameError: problem }));
      return;
    }
    update((s) => ({ ...s, renameBusy: true, renameTarget: target, renameError: null }));
    if (ref.current.renameTarget !== target) return;
    try {
      const snapshot = await renameSession(title, target);
      const current = ref.current;
      if (current.renameTarget !== target) return;
      const renamed = snapshot.session;
      if (snapshot.workspace_path !== target.workspace || renamed?.id !== target.session_id ||
          renamed.parent_id !== null || renamed.title !== title) {
        throw new Error('The chat changed. Reopen it to check the title.');
      }
      if (inline && sameSubmission(inline, current)) handleDraftChange('');
      update((s) => ({
        ...s,
        board: applyAgentEvent(s.board, {
          type: 'session_updated', session_id: target.session_id, title,
          updated_at: Math.max(renamed.updated_at, s.board.activeSession?.updated_at ?? 0),
        }),
        renameOpen: false, renameTarget: null, renameSuggest: false,
        renameBusy: false, renameError: null, focusSignal: s.focusSignal + 1,
      }));
      void refreshProjects(true);
      void refreshHomeOverview(true);
      pushToast('success', 'Session renamed.');
    } catch (reason) {
      if (ref.current.renameTarget !== target) return;
      if (inline) {
        update((s) => ({ ...s, renameBusy: false, renameTarget: null }));
        pushToast('error', 'Could not rename the chat. Check its current title and try again.');
      } else {
        update((s) => ({ ...s, renameBusy: false, renameError: describeError(reason) }));
      }
    }
  }

  async function handleCopySanitizedSummary(sessionId: string) {
    const failure = 'Could not copy the sanitized summary.';
    try {
      const summary = await exportSanitizedSessionJson(sessionId);
      await copySessionValue(summary, 'Sanitized summary copied.', failure);
    } catch {
      pushToast('error', failure);
    }
  }

  async function handleExportSession() {
    const cur = ref.current;
    const session = cur.board.activeSession;
    if (!session || session.id !== cur.board.activeSessionId) {
      pushToast('info', 'Start a conversation before exporting.');
      return;
    }
    const target = { sessionId: session.id, createdAt: session.created_at, workspace: cur.board.workspacePath };
    const current = () => ref.current.composerOwner === cur.composerOwner && !ref.current.pendingSessionId &&
      ref.current.view === cur.view && ref.current.preferences.activeTabId === cur.preferences.activeTabId &&
      ref.current.board.activeSessionId === session.id && exportOwner(ref.current.board, target);
    if (!current()) return;
    if (hasVisibleRecording(cur.board, session.id)) {
      pushToast('info', RECORDED_SESSION_EXPORT);
      return;
    }
    try {
      const json = await exportSessionJson(session.id);
      if (!current()) return;
      if (typeof json !== 'string' || !json) throw new Error('Invalid session export');
      if (hasVisibleRecording(ref.current.board, session.id)) {
        pushToast('info', RECORDED_SESSION_EXPORT);
        return;
      }
      const copied = await copyToClipboard(json);
      if (!copied) {
        pushToast('error', 'Couldn’t copy JSON.');
        return;
      }
      pushToast('success', 'JSON copied.');
    } catch (reason) {
      if (!current()) return;
      if (reason === RECORDED_SESSION_EXPORT) pushToast('info', RECORDED_SESSION_EXPORT);
      else pushToast('error', 'Could not export the session.');
    }
  }

  async function handleSaveSessionExport(format: 'json' | 'markdown', origin?: SessionExportTarget) {
    const board = ref.current.board;
    const active = board.activeSession ?? board.sessions.find((row) => row.id === board.activeSessionId);
    const target = origin ?? (active && active.id === board.activeSessionId
      ? { sessionId: active.id, createdAt: active.created_at, workspace: board.workspacePath }
      : null);
    if (!target) {
      pushToast('info', 'Start a conversation before exporting.');
      return;
    }
    const { sessionId } = target;
    try {
      await withSessionExport(pendingExports.current, sessionId, async () => {
        let current = ref.current.board;
        if (!current.sessions.some((entry) => entry.id === sessionId) && current.activeSessionId !== sessionId) {
          if (current.busy || current.cancelling) {
            pushToast('info', 'Turn is running.');
            return;
          }
          await handleOpenSession(sessionId);
          current = ref.current.board;
          if (current.activeSessionId !== sessionId) return;
        }
        const session = exportOwner(current, target);
        if (!session) {
          pushToast('info', 'The session or project changed. Choose the session again.');
          return;
        }
        if (format === 'markdown') {
          const saved = await saveSessionMarkdown(target);
          if (saved) pushToast('success', sessionExportSavedToast(saved, format));
          return;
        }
        const owner = ref.current;
        const stillCurrent = () => ref.current.composerOwner === owner.composerOwner && !ref.current.pendingSessionId &&
          ref.current.view === owner.view && ref.current.preferences.activeTabId === owner.preferences.activeTabId &&
          exportOwner(ref.current.board, target);
        if (!stillCurrent()) return;
        // The visible window can omit older recordings. Only the native
        // recording guard can route a hidden attachment to this same Save.
        let recorded = hasVisibleRecording(current, sessionId);
        let json: string | undefined;
        if (!recorded) {
          try {
            json = await exportSessionJson(sessionId);
          } catch (reason) {
            if (reason !== RECORDED_SESSION_EXPORT) throw reason;
            recorded = true;
          }
        }
        if (!stillCurrent()) return;
        if (recorded || hasVisibleRecording(ref.current.board, sessionId)) {
          const saved = await saveRecordedSessionJson(target);
          if (saved && stillCurrent()) pushToast('success', sessionExportSavedToast(saved));
          return;
        }
        if (typeof json !== 'string' || !json) throw new Error('Invalid session export');
        const selected = await pickSessionExportPath(
          defaultSessionExportPath(target.workspace, sessionTitle(session)),
        );
        if (selected === null || !stillCurrent() || hasVisibleRecording(ref.current.board, sessionId)) return;
        const saved = await writeSessionExport(selected, json);
        pushToast('success', sessionExportSavedToast(saved));
      });
    } catch (reason) {
      const label = format === 'markdown' ? 'Markdown' : 'session JSON';
      pushToast('error', format === 'json' ? 'Could not save the session JSON.' :
        `Could not save the ${label}. ${describeError(reason)}`);
    }
  }

  function openWorkspaceDialog() {
    const cur = ref.current;
    if (
      cur.phase === 'loading' ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    update((s) => ({
      ...s,
      workspaceOpen: true,
      workspaceError: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
    }));
  }

  function closeWorkspaceDialog() {
    if (ref.current.workspaceBusy) return;
    update((s) => ({
      ...s,
      workspaceOpen: false,
      workspaceError: null,
      focusSignal: s.focusSignal + 1,
    }));
  }

  async function submitWorkspace(
    path: string,
    successToast?: string,
    keepPopoverOnError = false,
    /** T48: worktree creates pass their own toast kind/action (e.g. failed startup). */
    successToastOptions: {
      kind?: ToastKind; action?: ToastAction;
      recall?: { source: DraftCheckout; target: DraftCheckout };
      project?: boolean;
    } = {},
  ): Promise<boolean> {
    flushPendingDeltas();
    const { recall } = successToastOptions;
    const origin = ref.current;
    if (origin.workspaceBusy || (recall && !untouchedCheckoutDraft(origin))) return false;
    // T31: delete_session is workspace-scoped — commit an open undo window
    // before the runtime switches projects.
    if (ref.current.pendingDelete !== null) await flushPendingDelete();
    if (ref.current.workspaceBusy) return false;
    update((s) => ({ ...s, workspaceBusy: true, workspaceError: null }));
    try {
      const snapshot = recall ? await restoreDraftCheckout(recall.source, recall.target) : await openWorkspace(path);
      if (recall && (snapshot.workspace_path !== path || snapshot.session !== null ||
          ref.current.composerOwner !== origin.composerOwner || ref.current.board.workspacePath !== recall.source.path)) {
        update((s) => ({ ...s, workspaceBusy: false }));
        return false;
      }
      lastResyncAtRef.current = Date.now();
      lastTurnCountRef.current = 0;
      lastSessionKeyRef.current = null;
      const sameSession =
        (snapshot.session?.id ?? null) === ref.current.board.activeSessionId;
      const nextDraft = sameSession
        ? ref.current.draft
        : draftForSession(snapshot.session?.id ?? null);
      update((s) => ({
        ...s,
        board: stateFromSnapshot(snapshot, undefined, { fresh: true }),
        draft: nextDraft,
        historyCursor: sameSession ? s.historyCursor : null,
        historyDraft: sameSession ? s.historyDraft : '',
        workspaceAccess: null, // Reopening even the same folder starts a new lifetime.
        workspaceOpen: false,
        workspaceBusy: false,
        workspaceError: null,
        startupError: '',
        phase: 'ready',
        view: 'workbench',
        workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
        followLatest: true,
        showJump: false,
        composerMenu: null,
        focusSignal: s.focusSignal + 1,
      }));
      void refreshProjects(true);
      void refreshHomeOverview(true);
      if (successToastOptions.project && snapshot.session === null) offerProjectWorktree();
      pushToast(
        successToastOptions.kind ?? 'success',
        successToast ?? `Opened ${workspaceBasename(snapshot.workspace_path)}.`,
        successToastOptions.action !== undefined
          ? { action: successToastOptions.action }
          : {},
      );
      return true;
    } catch (reason) {
      if (recall) {
        update((s) => ({ ...s, workspaceBusy: false }));
        return false;
      }
      const message = describeError(reason);
      update((s) => ({
        ...s,
        workspaceBusy: false,
        workspaceError: message,
        board: pushAlert(s.board, 'error', `Could not open workspace: ${message}`),
        // A switch picked from the project menu has no dialog to return focus
        // to; put focus back in the composer. A modal switch keeps its focus,
        // and a create-and-open from the worktree picker keeps the popover so
        // its inline error stays visible.
        focusSignal:
          s.workspaceOpen || keepPopoverOnError ? s.focusSignal : s.focusSignal + 1,
      }));
      return false;
    }
  }

  // --- Updates -------------------------------------------------------------
  async function refreshAppVersion() {
    try {
      const version = await getAppVersion();
      update((s) => ({ ...s, appVersion: version.length > 0 ? version : null }));
    } catch {
      // Plain Vite/browser QA has no Tauri app plugin: keep the fallback.
    }
  }

  async function handleCheckUpdates() {
    if (!canCheckForUpdates(ref.current.update.phase)) return;
    update((s) => ({ ...s, update: updateReducer(s.update, { type: 'check-started' }) }));
    try {
      const feed = await checkUpdateFeed();
      update((s) => ({
        ...s,
        update: updateReducer(s.update, { type: 'check-succeeded', feed }),
      }));
    } catch (reason) {
      update((s) => ({
        ...s,
        update: updateReducer(s.update, {
          type: 'check-failed',
          message: updateErrorMessage(reason),
        }),
      }));
    }
  }

  function handleRequestInstall() {
    if (!canInstallUpdate(ref.current.update)) return;
    update((s) => ({ ...s, update: updateReducer(s.update, { type: 'install-requested' }) }));
  }

  function handleCancelInstall() {
    if (ref.current.update.phase !== 'confirming') return;
    update((s) => ({ ...s, update: updateReducer(s.update, { type: 'install-cancelled' }) }));
  }

  async function handleConfirmInstall(displayed: string | null) {
    const version = confirmedVersion(ref.current.update, displayed);
    if (!version) return;
    update((s) => ({ ...s, update: updateReducer(s.update, { type: 'install-started' }) }));
    try {
      // Resolves only once the host has begun installing/restarting the app.
      await installNativeUpdate(version);
      update((s) => ({ ...s, update: updateReducer(s.update, { type: 'install-restarting' }) }));
    } catch (reason) {
      // Re-enable retry with a readable reason; the reducer keeps the feed.
      update((s) => ({
        ...s,
        update: updateReducer(s.update, {
          type: 'install-failed',
          message: updateErrorMessage(reason),
        }),
      }));
    }
  }

  function handleUpdateProgress(progress: UpdateProgress) {
    update((s) => ({ ...s, update: updateReducer(s.update, { type: 'progress', progress }) }));
  }

  async function handleUndo() {
    flushPendingDeltas();
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.board.busy ||
      cur.undoing ||
      workerParentId(cur.board) !== null ||
      cur.resyncing ||
      cur.board.activeSessionId === null
    ) {
      return;
    }
    update((s) => ({ ...s, undoing: true }));
    try {
      const result = await undoSnapshot(cur.board.activeSessionId);
      const count = result.restored_files.length;
      pushToast(
        'success',
        count > 0
          ? `Restored ${pluralize(count, 'file')} from the latest snapshot.`
          : 'Restored the latest snapshot.',
      );
    } catch (reason) {
      update((s) => ({
        ...s,
        board: commandFailed(s.board, `Could not undo: ${describeError(reason)}`),
      }));
    } finally {
      update((s) => ({
        ...s,
        undoing: false,
        reviewRefreshKey: dockTabOpen(s.workspaceDock, 'review')
          ? s.reviewRefreshKey + 1
          : s.reviewRefreshKey,
      }));
    }
  }

  /**
   * T58: redo the most recently undone snapshot. Mirrors `handleUndo`'s
   * guards and refresh: the backend rejects while a turn is running or the
   * redo stack is empty/invalidated (`Nothing to redo.`). The Review panel is
   * refreshed because the workspace changed back to the pre-undo state.
   */
  async function handleRedo() {
    flushPendingDeltas();
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.board.busy ||
      cur.redoing ||
      workerParentId(cur.board) !== null ||
      cur.resyncing ||
      cur.board.activeSessionId === null
    ) {
      return;
    }
    update((s) => ({ ...s, redoing: true }));
    try {
      const result = await redoSnapshot(cur.board.activeSessionId);
      const count = result.restored_files.length;
      pushToast(
        'success',
        count > 0
          ? `Redid ${pluralize(count, 'file')} from the undone snapshot.`
          : 'Redid the last undo.',
      );
    } catch (reason) {
      update((s) => ({
        ...s,
        board: commandFailed(s.board, `Could not redo: ${describeError(reason)}`),
      }));
    } finally {
      update((s) => ({
        ...s,
        redoing: false,
        reviewRefreshKey: dockTabOpen(s.workspaceDock, 'review')
          ? s.reviewRefreshKey + 1
          : s.reviewRefreshKey,
      }));
    }
  }

  function ownsImport(attempt: SessionImport) {
    return replyMount.current === attempt.mount && ref.current.importing === attempt;
  }

  function finishImport(attempt: SessionImport, error?: string) {
    if (!ownsImport(attempt)) return;
    update((s) => ({ ...s, importing: null }));
    if (error) pushToast('error', error);
    restoreShellFocus(attempt.anchor);
  }

  /** Only the host receipt can select the new conversation. A creation
   * broadcast, a dismissed picker or a retired tab cannot replace a draft. */
  function openImportedSession(attempt: SessionImport, snapshot: WorkspaceSnapshot) {
    if (!ownsImport(attempt)) return;
    if (!matchesSessionImport(snapshot, attempt.owner)) {
      finishImport(attempt, 'Could not verify the imported chat in this project.');
      return;
    }
    const board = stateFromSnapshot(snapshot, undefined, { fresh: true });
    const nextDraft = draftForSession(board.activeSessionId);
    lastResyncAtRef.current = Date.now();
    lastTurnCountRef.current = 0;
    lastSessionKeyRef.current = null;
    update((s) => ({
      ...s,
      importing: null,
      board,
      draft: nextDraft,
      historyCursor: null,
      historyDraft: '',
      pendingSessionId: null,
      view: 'workbench',
      workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
      followLatest: true,
      showJump: false,
      focusSignal: s.focusSignal + 1,
    }));
    void refreshProjects(true);
    void refreshHomeOverview(true);
    void refreshComposerMenu(true);
    pushToast('success', attempt.review
      ? 'Imported the OpenCode conversation into a new chat.'
      : sessionImportSuccessToast(sessionTitle(snapshot.session), snapshot.messages.length));
  }

  async function commitSessionImport(attempt: SessionImport, load: () => Promise<WorkspaceSnapshot>) {
    if (!ownsImport(attempt) || attempt.committing) return;
    const committing = { ...attempt, committing: true };
    update((s) => ({ ...s, importing: committing }));
    if (!ownsImport(committing)) return;
    try {
      openImportedSession(committing, await load());
    } catch {
      finishImport(committing, attempt.review
        ? 'Could not complete the import. Review the file again in this project.'
        : 'Could not import this conversation. Choose a supported local JSON file and try again.');
    }
  }

  function confirmSessionImport(attempt: SessionImport) {
    const ticket = attempt.review?.ticket;
    if (!ticket || document.hidden) return;
    void commitSessionImport(attempt, () => confirmOpenCodeImport(attempt.owner, ticket));
  }

  function importBlockReason(cur: AppState): string | undefined {
    if (cur.importing) return 'An import is already in progress';
    if (!isTauri()) return 'Open the desktop app to import a conversation';
    if (document.querySelector('[data-source-editor], [data-review-comment-input], .followup-queue-edit-input')) {
      return 'Finish editing before importing a conversation';
    }
    return sessionImportBlocked(cur) ?? historySwitchBlocked(cur);
  }

  /** With files, native code owns both the picker and the bytes throughout
   * consent. Existing JSON and text-only imports retain their own pickers. */
  async function handleImportSession(
    mode: 'session' | 'text' | 'files' = 'session',
    anchor = document.activeElement instanceof HTMLElement ? document.activeElement : null,
  ) {
    flushPendingDeltas();
    const cur = ref.current;
    const reason = importBlockReason(cur);
    if (reason) {
      pushToast('info', reason);
      restoreShellFocus(anchor);
      return;
    }
    const owner = { workspacePath: cur.board.workspacePath, sessionId: cur.board.activeSessionId };
    const attempt: SessionImport = { owner, anchor, mount: replyMount.current };
    update((s) => ({ ...s, importing: attempt }));
    if (!ownsImport(attempt)) return;
    try {
      if (mode === 'files') {
        const result = await reviewOpenCodeImport(owner);
        if (result === null) return finishImport(attempt);
        const review = checkedSessionImport(result);
        if (!review || !ownsImport(attempt)) {
          discardSessionImport(importTicket(result));
          finishImport(attempt, 'Could not verify this conversation. Choose the file again.');
          return;
        }
        update((s) => ({ ...s, importing: { ...attempt, review } }));
        return;
      }
      const textOnly = mode === 'text';
      const selected = await pickSessionImportPath(textOnly);
      if (!ownsImport(attempt)) return;
      if (selected === null) return finishImport(attempt);
      await commitSessionImport(attempt, () => importSessionFile(selected, textOnly, owner));
    } catch {
      finishImport(attempt, 'Could not import this conversation. Choose a supported local JSON file and try again.');
    }
  }

  // `/compact`: the host summarizes the active session and emits
  // `ContextCompacted`; resync right after so the transcript shows the notice.
  // Busy/no-session/refusal messages come straight from the backend.
  async function handleCompact() {
    flushPendingDeltas();
    const cur = ref.current;
    if (
      cur.phase !== 'ready' ||
      cur.compacting ||
      workerParentId(cur.board) !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    update((s) => ({ ...s, compacting: true }));
    try {
      const compacted = await compactNow();
      await resync();
      pushToast(
        compacted ? 'success' : 'info',
        compacted ? 'Context compacted' : 'Nothing to compact',
      );
    } catch (reason) {
      pushToast('error', describeError(reason));
    } finally {
      update((s) => ({ ...s, compacting: false }));
    }
  }

  function moveApprovalBlock(move?: MoveReview | null): string | undefined {
    if (!move) return;
    const current = ref.current;
    const board = current.board;
    if (current.phase !== 'ready' || current.workspaceBusy || current.pendingSessionId ||
        current.deleting || current.moving || current.resyncing || current.navigating ||
        current.setupReconfigure || current.importing || isUpdateInFlight(current.update.phase) ||
        move.workspace !== board.workspacePath ||
        !board.sessions.some((row) => row.id === move.ids[0] && row.parent_id === null)) {
      return 'The source chat is unavailable. Deny this request and review it again in its workspace.';
    }
    const running = runningSessionIdsOf(board);
    for (const id of move.ids) {
      if (id === board.activeSessionId || running.includes(id) || current.stoppingSessionIds.includes(id) ||
          current.pendingDelete?.hiddenIds.includes(id)) {
        return 'One of these chats is open or busy. Deny this request and try again when it is idle.';
      }
      const key = queueStorageKey(id);
      if (draftForSession(id) || queueForSession(queuesRef.current, id).length ||
          heldQueuesRef.current.has(key) || drainingRef.current === key ||
          hiddenDrainInFlightRef.current.has(id) || pendingDrainRef.current?.sessionId === id) {
        return 'This chat or one of its workers has unsent work. Deny the move and review its draft or queue first.';
      }
    }
  }

  async function handlePermissionDecision(
    request: PermissionRequest,
    choice: PermissionDecision | 'accept-all',
  ): Promise<{ ok: boolean; message?: string }> {
    const origin = ref.current;
    const mount = replyMount.current;
    if (origin.phase !== 'ready' || currentPermission(origin.board.permissions) !== request ||
        state.composerOwner !== origin.composerOwner || automaticReplies.current.has(request.id)) {
      return { ok: false, message: 'Review the current request before responding.' };
    }
    const owner = permissionScope(origin.board, request.session_id);
    const localShell = origin.shellMode && request.action === 'shell' &&
      request.session_id === origin.board.activeSessionId;
    if ((choice === 'allow_always' || choice === 'accept-all') &&
        (!owner || requiresOneTimeConsent(request) || localShell ||
          (choice === 'accept-all' && !permissionAutoApproved('acceptAll', request)))) {
      return { ok: false, message: 'Allow this request once instead.' };
    }
    const decision = choice === 'accept-all' ? 'allow' : choice;
    const review = sessionReview(request);
    if (review && decision !== 'deny') {
      const blocked = moveApprovalBlock(review.move);
      if (blocked) return { ok: false, message: blocked };
      if (decision !== 'allow' || review.missingPreview || origin.pendingSessionId !== null || origin.workspaceBusy) {
        return { ok: false, message: 'Review the request again after the chat finishes loading.' };
      }
    }

    if (decision === 'deny' && origin.sessionJobs?.copyPermission === request) revokeJobCopy();
    const result = await permissionReplies.submit(request,
      () => replyPermission(request.id, decision), () => checkPermissionPending(request.id));
    if (result === 'discarded' || mount !== replyMount.current) return { ok: false };
    const current = ref.current;
    const head = currentPermission(current.board.permissions);
    const sameView = current.phase === 'ready' && origin.composerOwner === current.composerOwner;
    if (result === 'retry') {
      return { ok: false, message: choice === 'allow_always'
        ? 'The request is still open. This action may require a one-time decision.'
        : 'The request is still open.' };
    }
    if (head === request) {
      update((s) => ({
        ...s,
        board: result === 'absent' || !sameView
          ? dismissPermission(s.board, request.id)
          : applyAgentEvent(s.board, { type: 'permission_resolved', request_id: request.id, decision }),
      }));
    }
    if (result === 'absent') {
      if (head === request && sameView) pushToast('info', 'This permission request is no longer pending.');
      return { ok: false };
    }
    // A matching event may win the race with the command. It dismisses the
    // prompt but never grants persistent access without a timely receipt.
    if (choice === 'accept-all' && owner && sameView &&
        (head === request || (!head && lastAllowed.current === request.id))) {
      const scope = permissionScope(current.board, request.session_id);
      if (result === 'accepted' && current.accessModes === origin.accessModes &&
          !current.workspaceBusy && !current.pendingSessionId && !current.setupReconfigure &&
          scope?.root === owner.root && scope.workspace === owner.workspace) {
        applyAccessMode(owner.root, 'acceptAll');
        pushToast('success', ACCEPT_ALL_IN_CHAT_TOAST);
      } else {
        pushToast('info', 'Allowed once. Future requests still use your previous settings.');
      }
    }
    return { ok: true };
  }

  // Capture once per opening, independently of which tab ultimately closes
  // the dock. A palette or compact header menu passes its original control.
  function rememberPanel(panel: Panel, anchor?: HTMLElement | null) {
    const cur = ref.current;
    if (cur.view === 'workbench' && (panel === 'dock' ? cur.workspaceDock.open : cur.terminalOpen)) return;
    focusReturnTicket.current += 1;
    panelOrigins.current[panel] = panelOrigin(workspacePanelOwner(cur, 'workbench'), anchor ?? document.activeElement);
  }

  function returnFromPanel(panel: Panel, trigger: HTMLElement | null, restore: boolean, jump?: HTMLElement | null) {
    const owner = workspacePanelOwner(ref.current);
    const origin = jump ? panelOrigin(owner, jump) : panelOrigins.current[panel];
    delete panelOrigins.current[panel];
    // A pending terminal can also close itself when its original chat goes away.
    if (!restore || (origin && origin.owner !== owner) || !releasePanelFocus(panel)) return;
    const allowed = shellFocusGuard(trigger);
    // Let React hide the panel before measuring which header controls fit.
    // A new chat, reopened panel, modal or later focus always takes priority.
    window.setTimeout(() => {
      const cur = ref.current;
      if (!allowed() || !windowFocusedRef.current || cur.view !== 'workbench' ||
          workspacePanelOwner(cur) !== owner || (panel === 'dock' ? cur.workspaceDock.open : cur.terminalOpen) ||
          document.querySelector('[role="menu"], .dropdown-menu, .composer-popup')) return;
      const target = panelTarget(origin);
      if (panel === 'terminal' && cur.workspaceDock.open && cur.workspaceDock.tab) {
        // A terminal can be opened from the dock itself. In narrow windows
        // and expanded Review the dock covers the entire chat and header.
        const covered = cur.workspaceDock.expanded ||
          window.matchMedia?.('(max-width: ' + WORKSPACE_DOCK_OVERLAY_BREAKPOINT + 'px)').matches;
        if (!target || (covered && target.closest('.workbench-shell'))) {
          const tab = document.getElementById('dock-tab-' + cur.workspaceDock.tab);
          if (tab && !tab.closest('[inert], [hidden]')) {
            tab.focus({ preventScroll: true });
            if (document.activeElement === tab) return;
          }
        }
      }
      focusHeaderAction(target ?? trigger, trigger);
      if (document.activeElement !== document.body) return;
      if (target && trigger) focusHeaderAction(trigger);
      if (document.activeElement !== document.body) return;
      const fallback = readingNow.current ? '[data-session-heading], .new-thread-stage' : '.composer-input';
      document.querySelector<HTMLElement>(fallback)?.focus({ preventScroll: true });
    }, 0);
  }

  // --- T72 unified Workspace dock: selection / Inspector --------------------
  // Stable identity: `TurnCard` is memoized and receives this callback, so a
  // new closure per App render would defeat the memo check on every card.
  // Clicking a tool row or `View diff` selects that call and shows the
  // Inspector tab (switching the dock if another tab was active). The
  // selection is kept when the dock closes, so reopening the Inspector always
  // shows the newest diff the user was looking at.
  const handleSelectTool = useCallback((callId: string) => {
    rememberPanel('dock');
    update((s) => ({
      ...s,
      board: selectTool(s.board, callId),
      planJump: undefined,
      workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'inspector'),
    }));
  }, [update]);

  // T36: memoized TurnCards receive stable history-action callbacks; the latest
  // closures are read through actionsRef (updated on every render).
  const handleReviewDraft = useCallback((request: TurnRequest) =>
    actionsRef.current.reviewRequestDraft(request), []);
  const handleForkHere = useCallback((messageId: string) => {
    actionsRef.current.handleForkFromMessage(messageId);
  }, []);
  const handleRewindHere = useCallback((messageId: string) => {
    actionsRef.current.handleRewindToMessage(messageId);
  }, []);
  function workingPlanBlocked(s: AppState): string | undefined {
    if (s.view !== 'workbench' || !s.board.workspacePath ||
        (s.board.activeSession?.id ?? null) !== s.board.activeSessionId) return 'Open a workspace chat';
    if (!workbenchInputAvailable(s, true) || s.attachmentRead || s.worktreeMenuAnchor ||
        s.secretReview || s.board.cancelling || s.rewinding || s.compacting ||
        editingQuoteComment(s.quotes)) return 'Finish the current action first';
  }

  function showWorkingPlan(anchor: HTMLElement | null, source: 'palette' | 'command' | 'current' = 'palette') {
    const consume = source === 'command';
    const cur = ref.current;
    if (workingPlanBlocked(cur) || cur.paletteOpen || document.querySelector('[data-review-comment-input]')) {
      pushToast('info', 'Finish the current action before opening the working plan.');
      return;
    }
    // On a cold open the loading panel holds keyboard focus until the
    // Inspector arrives. A later user focus or modal always wins.
    let origin = document.activeElement;
    const jump = {
      anchor, owner: cur.composerOwner, tab: cur.preferences.activeTabId,
      reveal(node: HTMLElement) {
        const current = ref.current;
        const active = document.activeElement;
        if (current.planJump !== jump || workingPlanBlocked(current) || document.hidden ||
            !node.isConnected || node.closest('[hidden], [inert]') ||
            document.querySelector('[aria-modal="true"], [data-context-menu]') ||
            (active && active !== origin && active !== document.body && active !== document.documentElement)) return;
        node.focus({ preventScroll: true });
        if (document.activeElement !== node) return;
        origin = node;
        const panel = node.closest<HTMLElement>('.inspector-panel');
        if (!panel) return;
        const start = node.getBoundingClientRect().top;
        const row = source === 'current'
          ? node.querySelector<HTMLElement>('[aria-current="step"]')?.getBoundingClientRect() : undefined;
        // Only an explicit click on the task moves to the row. Later updates
        // must not scroll a long plan out from under someone reading it.
        const top = row && row.bottom - start > panel.clientHeight - 24 ? row.top : start;
        panel.scrollTop += top - panel.getBoundingClientRect().top - 12;
      },
    };
    if (consume) persistDraftForSession(cur.board.activeSessionId, '');
    rememberPanel('dock', anchor);
    update((s) => ({
      ...s,
      ...(consume ? { draft: '', historyCursor: null, historyDraft: '' } : {}),
      planJump: jump,
      workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'inspector'),
    }));
  }

  const closeInspector = useCallback(() => {
    update((s) => {
      const next = closeWorkspaceDockTab(s.workspaceDock, 'inspector');
      return next === s.workspaceDock ? s : { ...s, workspaceDock: next };
    });
  }, [update]);

  function toggleInspector(anchor?: HTMLElement | null) {
    if (dockTabOpen(ref.current.workspaceDock, 'inspector')) {
      closeDock();
      return;
    }
    rememberPanel('dock', anchor);
    update((s) => ({
      ...s,
      view: 'workbench',
      workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'inspector'),
    }));
  }

  // --- T30 Review tab -------------------------------------------------------
  // A focused, read-only workbench tool. Opening it (from any tab or from the
  // palette/shortcut, which also brings the workbench forward) keeps the
  // remembered return focus so Esc/X restores the trigger/composer/palette
  // anchor. `openReview` accepts an explicit anchor (palette command) because
  // the palette input unmounts before focus can be read back.
  function openReview(returnFocus?: HTMLElement | null) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    if (dockTabOpen(cur.workspaceDock, 'review')) return;
    rememberPanel('dock', returnFocus);
    update((s) => ({
      ...s,
      view: 'workbench',
      workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'review'),
      sessionMenu: null,
      projectMenuAnchor: null,
    }));
  }

  function closeReview(restoreFocus = true) {
    if (!dockTabOpen(ref.current.workspaceDock, 'review')) return;
    if (document.querySelector('[data-review-comment-input]')) {
      pushToast('info', 'Save or cancel the comment first');
      return;
    }
    const jump = ref.current.reviewChange?.anchor;
    update((s) => {
      const next = closeWorkspaceDockTab(s.workspaceDock, 'review');
      return next === s.workspaceDock ? s : { ...s, workspaceDock: next };
    });
    returnFromPanel('dock', reviewTriggerRef.current, restoreFocus, jump);
  }

  function reviewCommentBlocksFiles() {
    if (!dockTabOpen(ref.current.workspaceDock, 'review') ||
        !document.querySelector('[data-review-comment-input], [data-review-comment-confirm]')) return false;
    pushToast('info', 'Save or cancel the comment first');
    return true;
  }

  function returnToFiles(file: NonNullable<AppState['reviewFile']>) {
    if (ref.current.reviewFile !== file || reviewCommentBlocksFiles()) return;
    const active = document.activeElement;
    update((s) => ({ ...s, workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'files') }));
    window.requestAnimationFrame(() => {
      const cur = ref.current;
      if (!dockTabOpen(cur.workspaceDock, 'files') || !canUseWorkbenchOverlay() ||
          cur.composerOwner !== file.owner || cur.preferences.activeTabId !== file.tab ||
          (document.activeElement !== active && document.activeElement !== document.body &&
            document.activeElement?.id !== 'dock-tab-files')) return;
      const anchor = file.returnTo;
      if (anchor.isConnected && !anchor.closest('[hidden], [inert]')) anchor.focus({ preventScroll: true });
      else document.getElementById('dock-tab-files')?.focus();
    });
  }

  function toggleReview(anchor?: HTMLElement | null) {
    if (dockTabOpen(ref.current.workspaceDock, 'review')) closeReview();
    else openReview(anchor);
  }

  /** T61: Esc leaves the full-width Review state before it closes the dock. */
  function collapseReview() {
    update((s) => {
      const next = setWorkspaceDockExpanded(s.workspaceDock, false);
      return next === s.workspaceDock ? s : { ...s, workspaceDock: next };
    });
  }

  /** T72: Expand / Restore (Review). App owns the state so the dock root widens. */
  const setReviewExpanded = useCallback((next: boolean) => {
    update((s) => {
      const dock = setWorkspaceDockExpanded(s.workspaceDock, next);
      return dock === s.workspaceDock ? s : { ...s, workspaceDock: dock };
    });
  }, [update]);

  /** T72: switch the dock to a tab (in-dock tab strip, ←/→/Home/End). */
  const handleDockTabChange = useCallback((tab: WorkspaceDockTab) => {
    if (tab === 'files' && reviewCommentBlocksFiles()) return;
    update((s) => ({
      ...s,
      workspaceDock: openWorkspaceDockTab(s.workspaceDock, tab),
    }));
  }, [update]);

  /** T72: Review's changed-file count drives the quiet badge on the Review tab. */
  const handleReviewCountChange = useCallback((count: number | null) => {
    update((s) => (s.reviewChangedFiles === count ? s : { ...s, reviewChangedFiles: count }));
  }, [update]);

  // --- T38 in-app Browser tab ------------------------------------------------
  // The Browser tab owns the native child webview. Switching to it (or opening
  // it from the palette/shortcut) keeps the page alive; the native view is
  // hidden whenever the dock shows another tab, closes or an overlay is up, and
  // the tabs themselves are destroyed only when leaving the workbench / changing
  // workspace (T45/T56/T64 cleanup). Focus returns to the remembered trigger on
  // close so the panel never traps keyboard focus.
  function openBrowser(returnFocus?: HTMLElement | null) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    if (dockTabOpen(cur.workspaceDock, 'browser') && cur.view === 'workbench') return;
    rememberPanel('dock', returnFocus);
    update((s) => ({
      ...s,
      view: 'workbench',
      workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'browser'),
      sessionMenu: null,
      projectMenuAnchor: null,
    }));
  }

  function closeBrowser(restoreFocus = true) {
    if (!dockTabOpen(ref.current.workspaceDock, 'browser')) return;
    update((s) => {
      const next = closeWorkspaceDockTab(s.workspaceDock, 'browser');
      return next === s.workspaceDock ? s : { ...s, workspaceDock: next };
    });
    returnFromPanel('dock', browserTriggerRef.current, restoreFocus);
  }

  function toggleBrowser(anchor?: HTMLElement | null) {
    if (dockTabOpen(ref.current.workspaceDock, 'browser')) closeBrowser();
    else openBrowser(anchor);
  }

  /**
   * T72: close the dock through the active tab's own close path so the
   * remembered return focus / trigger focus behaves exactly like the tab's
   * shortcut. Used by the dock's X and by the single dock toggle.
   */
  function closeDock(restoreFocus = true) {
    const dock = ref.current.workspaceDock;
    if (!dock.open) return;
    switch (dock.tab) {
      case 'review':
        closeReview(restoreFocus);
        return;
      case 'browser':
        closeBrowser(restoreFocus);
        return;
      case 'files':
        closeFilesPanel(restoreFocus);
        return;
      case 'inspector': {
        const jump = ref.current.planJump;
        closeInspector();
        returnFromPanel('dock', inspectorTriggerRef.current, restoreFocus, jump?.anchor);
        return;
      }
      default:
        update((s) => ({ ...s, workspaceDock: closeWorkspaceDock(s.workspaceDock) }));
    }
  }

  /**
   * T72: the single dock toggle (top-right panel icon). Closing works like the
   * active tab's own close; reopening returns to the remembered tab (Files
   * before any tab was ever shown) and brings the workbench forward.
   */
  function toggleDock(anchor?: HTMLElement | null) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    if (cur.workspaceDock.open) {
      closeDock(true);
      return;
    }
    rememberPanel('dock', anchor);
    update((s) => ({
      ...s,
      view: 'workbench',
      workspaceDock: toggleWorkspaceDock(s.workspaceDock),
      sessionMenu: null,
      projectMenuAnchor: null,
    }));
  }

  // Drafts (T18): every edit persists under the active session's key (or the
  // new-thread bucket) and leaves history-browsing mode. History recall itself
  // updates only the visible draft, so the saved in-progress draft is never
  // overwritten until the user edits, sends, or switches sessions.
  const handleDraftChange = useCallback((input: string, media?: MediaChange) => {
    const current = ref.current;
    if (media && (state.composerOwner !== current.composerOwner ||
        media.draft !== current.draft || media.source !== current.pendingAttachments)) return;
    const command = setupCommand(input);
    const next = command?.input ?? input;
    // Keep a previous prompt parked while a slash action is being entered.
    // Never copy the action or its arguments to drafts or sidebar previews.
    if (!command && !isPrivatePrefix(next) && !isPrivateCommand(next)) persistDraftForSession(ref.current.board.activeSessionId, next);
    update((s) =>
      !media && s.draft === next && s.historyCursor === null && s.historyDraft === ''
        ? s
        : {
          ...s, draft: next, historyCursor: null, historyDraft: '',
          pendingAttachments: media ? (input === next ? media.next : plainAttachments(media.next)) : s.pendingAttachments,
        },
    );
  }, [update, state.composerOwner]);

  /**
   * Replace the staged attachment list (composer picker/paste/drop/remove).
   * In-memory only: nothing is written to localStorage.
   */
  // A picker may open synchronously between Enter and promise settlement,
  // before React can render a disabled button. Token identity also prevents
  // an old read's finally block from releasing a newer operation.
  const beginAttachmentRead = useCallback((context = false): AttachmentRead | null => {
    const cur = ref.current;
    if (context && !primaryComposerAvailable(cur)) return null;
    const owner = cur.composerOwner;
    if (cur.attachmentRead || cur.composerOwner !== state.composerOwner ||
        cur.phase !== 'ready' || cur.view !== 'workbench' || cur.shellMode || cur.pendingSessionId ||
        workerParentId(cur.board) !== null) return null;
    const token = Symbol();
    if (context) contextRead.current = token;
    update((s) => ({ ...s, attachmentRead: token }));
    return {
      current: () => {
        const s = ref.current;
        return s.attachmentRead === token && (!context || (contextRead.current === token &&
          s.composerOwner === owner && !s.shellMode && workbenchInputAvailable(s)));
      },
      release: () => {
        if (contextRead.current === token) contextRead.current = null;
        update((s) => s.attachmentRead === token ? { ...s, attachmentRead: null } : s);
      },
    };
  }, [state.composerOwner, update]);

  // Capture the exact selected request and composer at menu open. Re-check
  // both on selection and after the native read, including edit → erase and
  // tab → back. No command dispatch, history mutation or automatic submission.
  function reviewRequestDraft(request: TurnRequest): DraftAction | undefined {
    const { board, composerOwner, composerRevision, preferences } = ref.current;
    if (!board.activeSession || workerParentId(board) !== null) return;
    const target = draftTarget(request, board.activeSession, board.workspacePath);
    if (!target) return;
    const id = target.session_id;
    function available(revision: number, read?: AttachmentRead) {
      if (read && (draftRead.current !== read || !read.current() || getContextMenuRequest())) return false;
      const s = read ? { ...ref.current, attachmentRead: null } : ref.current;
      const field = composeInput.target.current?.field;
      if (!field?.isConnected || field.disabled || field.readOnly || field.value || field.dataset.composing ||
          field.closest('[inert]') || document.querySelector('.dictation-status') ||
          s.composerOwner !== composerOwner || s.composerRevision !== revision ||
          s.preferences.activeTabId !== preferences.activeTabId || s.board.activeSessionId !== id ||
          s.board.activeSession?.created_at !== board.activeSession?.created_at ||
          s.board.workspacePath !== board.workspacePath || !primaryComposerAvailable(s) ||
          !composerEmpty(s) || s.historyCursor !== null || s.historyDraft || s.fast || s.shellMode ||
          s.board.busy || s.resyncing || s.sideQuestion || s.goalSession || s.stoppingSessionIds.includes(id) ||
          s.pendingDelete || sendInFlightRef.current || mcpPromptBusyRef.current ||
          queueForSession(queuesRef.current, id).length || queueForSession(queuesRef.current, null).length) return false;
      const matches = s.board.turns.filter((turn) => turn.request?.id === request.id);
      return matches.length === 1 && matches[0].request === request && !matches[0].steerPending;
    }
    const enabled = available(composerRevision);
    return {
      enabled,
      description: enabled ? 'Review the saved request and its attachments before sending'
        : 'Requires an empty composer and an idle chat with no queued prompts',
      onSelect: async () => {
        if (!enabled || !available(composerRevision)) return;
        const read = beginAttachmentRead(true);
        if (!read) return;
        draftRead.current = read;
        const revision = ref.current.composerRevision;
        try {
          const message = await readUserDraft(target);
          if (!available(revision, read)) return;
          const restored = await recoverRequest(request, message);
          if (!available(revision, read)) return;
          if (!restored) {
            pushToast('info', 'The saved request changed or cannot be reused.');
            return;
          }
          read.release();
          update((s) => ({ ...s, ...restored, focusSignal: s.focusSignal + 1 }));
        } catch {
          if (available(revision, read)) pushToast('error', 'Could not restore this request as a draft.');
        } finally {
          if (draftRead.current === read) draftRead.current = null;
          read.release();
        }
      },
    };
  }

  const handleAttachmentsChange = useCallback((next: PendingAttachment[]) => {
    const cur = ref.current;
    if (state.composerOwner !== cur.composerOwner || cur.pendingAttachments === next) return;
    // A picker may finish after another draft edit. Preserve the latest
    // ranges of retained files rather than restoring its initial snapshot.
    const retained = new Map(cur.pendingAttachments.map((file) => [file.id, file]));
    let historyDraft = cur.historyDraft;
    if (cur.historyCursor !== null && historyMarks.current.size) {
      // A removal while reading history belongs to the parked draft. Never
      // delete matching text from the recalled prompt itself.
      let parked = restoreMarks(cur.pendingAttachments, historyDraft, historyMarks.current);
      for (const file of cur.pendingAttachments) {
        if (next.some((item) => item.id === file.id)) continue;
        const removal = removeAttachmentMentions(historyDraft, parked, file.id, { start: 0, end: 0 });
        if (removal) {
          parked = removal.attachments;
          historyDraft = removal.value;
        }
      }
      const setup = setupCommand(historyDraft);
      if (setup) historyDraft = setup.input;
      historyMarks.current = setup ? new Map() : saveMarks(parked);
      if (historyDraft !== cur.historyDraft) persistDraftForSession(cur.board.activeSessionId, historyDraft);
    }
    update((s) => ({
      ...s, historyDraft, pendingAttachments: next.map((file) => retained.get(file.id) ?? file),
    }));
  }, [update, state.composerOwner]);

  /**
   * T46: capture a selection or whole message into the composer's quote cards.
   * T49: Terminal selections and Review diff selections use the same handler
   * (same card list, cap/dedupe/limit, clear-on-send/failure/queue pipeline).
   * Stable because both memoized TurnCards and the floating selection popover
   * receive it. A first quote added to an empty prompt focuses the composer
   * (the placeholder now asks for a question); a fourth quote toasts
   * `Up to 3 quotes.`; a re-quoted passage toasts `Already quoted.`. The live
   * selection is always cleared after the attempt — the card is the capture,
   * and leaving the selection would keep the floating Quote button visible.
   * Quotes captured from the file viewer, Terminal, Review or Browser
   * always focus the composer (even with an existing draft) so focus never
   * strands on the menu/diff/page after the capture; transcript quotes keep
   * the T46 rule (only focus when the prompt is empty). Returns whether a
   * card was added.
   * Quotes are in-memory only and never written to localStorage.
   */
  const handleAddQuote = useCallback((draft: QuoteDraft) => {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure || cur.pendingSessionId !== null) return false;
    if (workerParentId(cur.board) !== null) {
      pushToast('info', 'Open the parent chat to add context to a follow-up.');
      return false;
    }
    const fromViewer = draft.role === 'file' || draft.role === 'file-comment';
    const fromSurface = fromViewer ||
      draft.role === 'terminal' ||
      draft.role === 'review' ||
      draft.role === 'review-comment' ||
      draft.role === 'browser';
    quoteSeqRef.current += 1;
    const result = addMessageQuote(cur.quotes, draft, { id: `quote-${quoteSeqRef.current}` });
    if (!result.added) {
      if (result.reason === 'limit') pushToast('info', QUOTE_LIMIT_TOAST);
      else if (result.reason === 'duplicate') pushToast('info', QUOTE_DUPLICATE_TOAST);
      clearTranscriptSelection();
      if (fromSurface && !fromViewer) {
        update((s) => ({ ...s, focusSignal: s.focusSignal + 1 }));
      }
      return false;
    }
    update((s) => ({
      ...s,
      quotes: result.quotes,
      // Transcript quotes focus the composer only when there is no prompt text
      // to keep typing in; with existing text the caret/focus stays where the
      // user left it. Terminal/Review captures always return focus here.
      ...(s.draft.trim().length === 0 || fromSurface
        ? { focusSignal: s.focusSignal + 1 }
        : null),
    }));
    clearTranscriptSelection();
    return true;
  }, [update]);

  function quoteCommentLocked(s: AppState, parent = workerParentId(s.board)): boolean {
    return s.view !== 'workbench' || s.shellMode || displayTransitionLocked(s) ||
      parent !== null || !!s.questions.pending.length || !!s.secretRequests.pending.length;
  }

  const handleQuoteComment = useCallback((target: MessageQuote, action: QuoteCommentAction) => {
    const cur = ref.current;
    if (cur.composerOwner !== state.composerOwner || quoteCommentLocked(cur)) return false;
    const quotes = changeQuoteComment(cur.quotes, target, action);
    if (quotes === cur.quotes) return false;
    update((s) => ({ ...s, quotes }));
    return true;
  }, [state.composerOwner, update]);

  // A slow, explicitly requested refresh may not take focus from a later
  // edit or from another chat. Cancel on input even if the user returns to
  // the same control before the read finishes.
  function handleRevealReview(quote: MessageQuote, anchor: HTMLButtonElement) {
    const target = reviewQuoteTarget(quote);
    const origin = ref.current;
    const focus = document.activeElement;
    if (!target || pendingReviewComment.current || !sameFileOwner(state, origin)) return;
    const control = new AbortController();
    const deadline = performance.now() + 5000;
    let opened = false;
    const available = () => {
      const cur = ref.current;
      return anchor.isConnected && !anchor.disabled && !anchor.closest('[inert], [hidden]') &&
        focus === document.activeElement && !getContextMenuRequest() &&
        !document.querySelector('[aria-modal="true"], dialog[open]') &&
        primaryComposerAvailable(cur) && !quoteCommentLocked(cur) && sameFileOwner(origin, cur) &&
        !editingQuoteComment(cur.quotes) && cur.quotes.includes(quote) &&
        cur.composerRevision === origin.composerRevision && cur.reviewRefreshKey === origin.reviewRefreshKey &&
        (opened ? dockTabOpen(cur.workspaceDock, 'review') : cur.workspaceDock === origin.workspaceDock);
    };
    if (!available() || reviewCommentBlocksFiles()) return;
    const request: ReviewCommentRequest = {
      target,
      valid: () => pendingReviewComment.current === request && performance.now() < deadline && available(),
      open: () => {
        opened = true;
        openReview(anchor);
      },
      finish: problem => {
        if (pendingReviewComment.current !== request) return;
        pendingReviewComment.current = null;
        control.abort();
        window.clearTimeout(timer);
        setReviewCommentRequest(null);
        if (problem && available()) pushToast('info', problem);
      },
    };
    const timer = window.setTimeout(() => request.finish('Review took too long. Try again.'), 5000);
    const cancel = () => request.finish();
    for (const event of ['keydown', 'pointerdown', 'focusin', 'input', 'wheel', 'visibilitychange']) {
      document.addEventListener(event, cancel, { capture: true, signal: control.signal });
    }
    window.addEventListener('blur', cancel, { signal: control.signal });
    pendingReviewComment.current = request;
    setReviewCommentRequest(request);
  }

  /** T46: remove one quote card (X on the card). */
  const handleRemoveQuote = useCallback((id: string) => {
    update((s) => {
      const next = removeMessageQuote(s.quotes, id);
      return next === s.quotes ? s : { ...s, quotes: next };
    });
  }, [update]);

  /** T46: Clear all quote cards. */
  const handleClearQuotes = useCallback(() => {
    update((s) => (s.quotes.length === 0 ? s : { ...s, quotes: [] }));
  }, [update]);

  /**
   * Prompt-history navigation (ArrowUp/Down from the composer). `older` enters
   * at the newest prompt (keeping the in-progress draft), walks to the oldest
   * and clamps there; `newer` walks back and restores the in-progress draft
   * after the newest entry. The composer's boundary checks decide when to call.
   */
  function handleHistoryNavigate(direction: HistoryDirection) {
    const cur = ref.current;
    const history = promptHistoryRef.current;
    if (history.length === 0 || isPrivateCommand(cur.draft)) return;
    if (direction === 'older') {
      const next = historyStep(cur.historyCursor, history.length, 'older');
      if (next === null) return;
      const inProgress = cur.historyCursor === null ? cur.draft : cur.historyDraft;
      if (cur.historyCursor === null) historyMarks.current = saveMarks(cur.pendingAttachments);
      update((s) => ({
        ...s,
        draft: history[next] ?? '',
        historyDraft: inProgress,
        pendingAttachments: historyMarks.current.size ? plainAttachments(s.pendingAttachments) : s.pendingAttachments,
        historyCursor: next,
        historyNavSignal: s.historyNavSignal + 1,
      }));
      return;
    }
    if (cur.historyCursor === null) return;
    const next = historyStep(cur.historyCursor, history.length, 'newer');
    if (next === null) {
      update((s) => ({
        ...s,
        draft: s.historyDraft,
        pendingAttachments: historyMarks.current.size
          ? restoreMarks(s.pendingAttachments, s.historyDraft, historyMarks.current) : s.pendingAttachments,
        historyDraft: '',
        historyCursor: null,
        historyNavSignal: s.historyNavSignal + 1,
      }));
      return;
    }
    update((s) => ({
      ...s,
      draft: history[next] ?? '',
      historyCursor: next,
      historyNavSignal: s.historyNavSignal + 1,
    }));
  }

  // Single top-level dispatcher for `/` commands selected from the composer
  // popup. Custom `.opencode/commands` templates and `/review` + `/init`
  // prefill the draft (never send); direct commands clear the slash text, bump
  // focus and delegate to the existing handlers so backend logic is not
  // duplicated. Mutating commands stay guarded while busy/locked and explain
  // why with a toast.
  function handleAgentCommand(cur: AppState, name: string) {
    if (cur.board.mode === 'explore') {
      pushToast('info', 'Switch to a primary chat before choosing an agent.');
      return;
    }
    const agents = cur.board.agents.filter((item) => item.mode === 'primary' || item.mode === 'all');
    if (cur.board.agent !== 'build' && !agents.some((item) => item.name === cur.board.agent)) {
      pushToast('info', 'The selected agent is unavailable. Refresh the workspace first.');
      return;
    }
    const next = name || nextAgentId(cur.board.agent, agents);
    if (!next) {
      pushToast('info', 'No custom primary agents are loaded in this workspace.');
      return;
    }
    if (next !== 'build' && !agents.some((item) => item.name === next)) {
      pushToast('info', 'Choose an available primary agent or use /agent build.');
      return;
    }
    if (next === cur.board.agent) {
      handleDraftChange('');
      return;
    }
    if (!changeSelection({ kind: 'agent', agent: next }, cur.selectionRevision, cur)) {
      pushToast('info', 'Wait for this chat to become idle before switching agents.');
    }
  }

  function handleComposerCommand(command: ComposerCommand, words = '') {
    const cur = ref.current;
    if (!workbenchInputAvailable(cur) || cur.shellMode || cur.attachmentRead ||
        editingQuoteComment(cur.quotes) || workerParentId(cur.board) !== null ||
        sendInFlightRef.current || mcpPromptBusyRef.current || cur.renameBusy) return;
    if (command.builtin && command.name === 'goal') {
      showGoal(null, goalCommand(cur.draft) ?? '');
      return;
    }
    if (command.builtin && command.name === 'btw') {
      showSideQuestion(null, sideCommand(cur.draft) ?? '');
      return;
    }
    if (command.builtin && (command.name === 'secret' || command.name === 'connect')) {
      consumeSetupCommand(cur, command.name);
      return;
    }
    if (command.builtin) {
      if (!cur.composerMenu && ['agent', 'rename', 'fast', 'speed'].includes(command.name)) {
        void refreshComposerMenu(true);
        pushToast('info', 'Wait for workspace commands to load, then try again.');
        return;
      }
      if (!buildDesktopCommands(cur.composerMenu, true)
        .some((item) => item.builtin && item.name === command.name)) return;
      if (command.name === 'todos') {
        if (!cur.composerMenu) {
          pushToast('info', 'Wait for workspace commands to load, then try again.');
          return;
        }
        const action = desktopAction(cur.draft);
        if (hasCommandControl(cur.draft) || action?.error ||
            (slashQuery(cur.draft) === null && action?.name !== 'todos')) return;
        showWorkingPlan(document.querySelector<HTMLElement>('.composer-input'), 'command');
        return;
      }
      const busy = selectionDisabledReason(cur.board);
      if (busy && !['terminal', 'open', 'settings', 'mcp'].includes(command.name)) {
        pushToast('info', 'Wait for the running turn to finish before using /' + command.name + '.');
        return;
      }
      if (['new', 'fork', 'import'].includes(command.name) &&
          (cur.pendingAttachments.length || cur.quotes.length)) {
        pushToast('info', 'Send or remove staged context before switching chats.');
        return;
      }
      if (command.name === 'fast' || command.name === 'speed') {
        if (fastTarget(cur.board)) toggleFast(true);
        else pushToast('info', 'Fast mode is unavailable for this model.');
        return;
      }
      if (command.name === 'agent') {
        handleAgentCommand(cur, words);
        return;
      }
      if (command.name === 'rename' && words) {
        const target = renameTarget(cur);
        if (!target) pushToast('info', 'Open an idle primary chat before renaming.');
        else void submitRename(words, target, cur);
        return;
      }
    }
    clearFast();
    // T57: choosing an MCP prompt row inserts `/server:prompt ` into the draft
    // (never sends by itself). The user types positional arguments and presses
    // Enter; the send/queue/steer boundary resolves `prompts/get`.
    if (command.mcp) {
      const insertion = `/${command.mcp.command} `;
      persistDraftForSession(ref.current.board.activeSessionId, insertion);
      update((s) => ({
        ...s,
        draft: insertion,
        historyCursor: null,
        historyDraft: '',
        focusSignal: s.focusSignal + 1,
      }));
      return;
    }
    const name = command.name.trim().toLowerCase();
    // Custom command templates and prompt-prefill commands fill the composer
    // and focus it; nothing runs until the user sends.
    const template = command.template ?? commandPrefill(name);
    if (template !== null) {
      if (goalCommand(template) !== null) {
        pushToast('warning', 'Review goals directly, outside a template.');
        return;
      }
      if (isPrivateCommand(template)) {
        pushToast('warning', sideCommand(template) !== null
          ? 'Review side questions directly, outside a template.'
          : 'Use a local setup command directly, outside a template.');
        return;
      }
      persistDraftForSession(ref.current.board.activeSessionId, template);
      update((s) => ({
        ...s,
        draft: template,
        historyCursor: null,
        historyDraft: '',
        focusSignal: s.focusSignal + 1,
      }));
      return;
    }
    // Direct commands consume the slash text and keep the composer focused —
    // except `/open`, which hands focus to the palette's search field. The
    // consumed text also clears the session's saved draft.
    const resetDraft = (focus = true) => {
      persistDraftForSession(ref.current.board.activeSessionId, '');
      update((s) => ({
        ...s,
        draft: '',
        historyCursor: null,
        historyDraft: '',
        focusSignal: focus ? s.focusSignal + 1 : s.focusSignal,
      }));
    };
    if (isUpdateInFlight(cur.update.phase)) {
      resetDraft();
      pushToast('warning', 'An update is installing — commands are unavailable until it finishes.');
      return;
    }
    if (name === 'open') {
      resetDraft(false);
      openPalette();
      return;
    }
    resetDraft();
    switch (name) {
      case 'compact':
        void handleCompact();
        return;
      case 'undo':
        if (cur.board.busy) {
          pushToast(
            'warning',
            'Cannot undo while a turn is running; wait for it to finish or cancel it.',
          );
          return;
        }
        if (cur.board.activeSessionId === null) {
          pushToast('info', 'Nothing to undo yet — start a conversation first.');
          return;
        }
        if (cur.undoing || cur.resyncing) {
          pushToast('info', 'Another workspace update is in progress; try again in a moment.');
          return;
        }
        void handleUndo();
        return;
      case 'redo':
        if (cur.board.busy) {
          pushToast(
            'warning',
            'Cannot redo while a turn is running; wait for it to finish or cancel it.',
          );
          return;
        }
        if (cur.board.activeSessionId === null) {
          pushToast('info', 'Nothing to redo yet — start a conversation first.');
          return;
        }
        if (cur.redoing || cur.resyncing) {
          pushToast('info', 'Another workspace update is in progress; try again in a moment.');
          return;
        }
        void handleRedo();
        return;
      case 'import':
        if (cur.importing || cur.resyncing) {
          pushToast('info', 'Another workspace update is in progress; try again in a moment.');
          return;
        }
        void handleImportSession();
        return;
      case 'new':
      case 'clear':
        if (cur.pendingSessionId !== null || cur.resyncing) {
          pushToast('info', 'Another session change is in progress; try again in a moment.');
          return;
        }
        void handleNewSession();
        return;
      case 'settings':
        handleOpenSettings();
        return;
      case 'terminal':
        // T69: same toggle handler as the top-right button, ⌘J and the palette.
        toggleTerminalPanel();
        return;
      case 'mcp':
        // T69: real deep link into Settings → MCP servers.
        openSettingsView('mcp');
        return;
      case 'reload':
        void handleReloadWorkspace();
        return;
      case 'model':
        if (cur.selection || cur.switchingEffort || cur.resyncing) {
          pushToast('info', 'The model is busy switching; try again in a moment.');
          return;
        }
        openModelPicker();
        return;
      case 'rename':
        if (cur.board.activeSessionId === null) {
          pushToast('info', 'Start a conversation before renaming.');
          return;
        }
        handleOpenRename();
        return;
      case 'export':
        if (cur.board.activeSessionId === null) {
          pushToast('info', 'Start a conversation before exporting.');
          return;
        }
        void handleExportSession();
        return;
      case 'fork':
        if (cur.board.activeSessionId === null) {
          pushToast('info', 'Start a conversation before forking.');
          return;
        }
        void handleForkSession(cur.board.activeSessionId);
        return;
      default:
        return;
    }
  }

  // --- Scroll / follow -----------------------------------------------------
  // A manually expanded prompt also changes the distance to the bottom.
  // Recheck before ResizeObserver can scroll its first lines out of view.
  const handleScroll = useCallback(() => {
    const el = scrollerRef.current;
    if (!el) return;
    if (promptCursor.current && Math.abs(el.scrollTop - promptCursor.current.scrollTop) >= 1) {
      promptCursor.current = null;
      update((s) => ({ ...s, messageNavAnnouncement: null }));
    }
    const near = el.scrollHeight - el.scrollTop - el.clientHeight <= 56;
    update((s) =>
      s.followLatest === near && s.showJump === !near
        ? s
        : { ...s, followLatest: near, showJump: !near },
    );
  }, [update]);

  function jumpToLatest() {
    promptCursor.current = null;
    update((s) => ({ ...s, messageNavAnnouncement: null, followLatest: true, showJump: false }));
    const el = scrollerRef.current;
    if (!el) return;
    el.scrollTo({
      top: el.scrollHeight,
      behavior: reducedMotionRef.current ? 'auto' : 'smooth',
    });
  }

  // --- Remote control (T14) ------------------------------------------------
  async function refreshRemoteStatus(): Promise<void> {
    update((s) => ({ ...s, remoteLoading: true, remoteError: null }));
    try {
      const status = await getRemoteStatus();
      update((s) => ({ ...s, remoteStatus: status, remoteLoading: false, remoteError: null }));
    } catch (reason) {
      update((s) => ({
        ...s,
        remoteLoading: false,
        remoteError: describeError(reason),
      }));
    }
  }

  async function runRemoteAction(
    action: () => Promise<RemoteStatus>,
    setBusy = true,
  ): Promise<void> {
    if (setBusy) update((s) => ({ ...s, remoteBusy: true, remoteError: null }));
    try {
      const status = await action();
      update((s) => ({
        ...s,
        remoteStatus: status,
        remoteBusy: false,
        remoteError: null,
      }));
    } catch (reason) {
      update((s) => ({
        ...s,
        remoteBusy: false,
        remoteError: describeError(reason),
      }));
    }
  }

  function handleRemoteRefresh(): void {
    void refreshRemoteStatus();
  }
  function handleRemoteStart(port: number): void {
    void runRemoteAction(() => startRemote(port));
  }
  function handleRemoteStop(): void {
    void runRemoteAction(() => stopRemote());
  }
  function handleRemoteRegeneratePin(): void {
    void runRemoteAction(() => regenerateRemotePin());
  }
  function handleRemoteTailscaleEnable(): void {
    void runRemoteAction(() => enableRemoteTailscale());
  }
  function handleRemoteTailscaleDisable(): void {
    void runRemoteAction(() => disableRemoteTailscale());
  }

  function chatWindowBlocked(cur: AppState) {
    if (cur.view !== 'workbench' || !cur.chatWindowOrigin ||
        !sameChatWindowTarget(cur.chatWindowOrigin, chatWindowTarget(cur))) {
      return 'Open a visible primary chat';
    }
    return windowActionBlocked(cur);
  }

  function windowActionBlocked(cur: AppState) {
    if (cur.openingChatWindow) return 'Opening chat window';
    if (cur.reopeningWindow) return 'Reopening chat window';
    if (settingsActionLocked(cur) || cur.permissionPending || cur.worktreeBusy || cur.renameOpen ||
        cur.moveTarget || cur.deleteTarget || cur.rewindTarget) return 'Another action is in progress';
  }

  function notifyClosedWindow(payload: unknown) {
    const receipt = closedWindowReceipt(payload);
    const recent = windowToasts.current;
    if (!receipt || recent.has(receipt) || ref.current.phase !== 'ready') return;
    const id = pushToast('info', 'Chat window closed.', {
      duration: 8000,
      action: {
        label: 'Undo', ariaLabel: 'Undo closing this chat window', windowUndo: true,
        onClick: () => void recoverChatWindow({ receipt, id }),
      },
    });
    recent.set(receipt, id);
    if (recent.size > 10) {
      const oldest = recent.entries().next().value;
      if (oldest) {
        recent.delete(oldest[0]);
        if (oldest[1] !== null) dismissToast(oldest[1]);
      }
    }
  }

  // The native host can skip a stale entry, or reopen via the chat's own
  // window action. Never guess which notification a generic open consumed.
  function retireWindowNotice(receipt: string) {
    const recent = windowToasts.current;
    const id = recent.get(receipt);
    if (typeof id !== 'number') return;
    recent.set(receipt, null);
    dismissToast(id);
  }

  async function recoverChatWindow(undo?: { receipt: string; id: number }) {
    const cur = ref.current;
    if (!isTauri() || windowActionBlocked(cur)) return;
    const recent = windowToasts.current;
    if (undo) {
      // Dismissed or expired Undo actions must never become "reopen latest".
      if (cur.paletteOpen || recent.get(undo.receipt) !== undo.id ||
          !cur.toasts.some((toast) => toast.id === undo.id && toast.action?.windowUndo)) return;
    } else {
      if (!cur.paletteOpen) return;
      closePalette(false);
    }
    update((s) => ({ ...s, reopeningWindow: true }));
    try {
      await reopenChatWindow(undo?.receipt);
      if (undo) retireWindowNotice(undo.receipt);
    } catch (reason) {
      if (noRecentWindow(reason)) pushToast('info', 'No recent window to reopen');
      else pushToast('error', 'Could not reopen the chat window. Try again.');
    } finally {
      update((s) => ({ ...s, reopeningWindow: false }));
    }
  }

  async function launchChatWindow(source: 'palette' | 'menu') {
    const cur = ref.current;
    const target = cur.chatWindowOrigin;
    if (!target || !isTauri() || target !== state.chatWindowOrigin || chatWindowBlocked(cur)) return;
    if (source === 'menu') {
      if (cur.sessionMenu !== state.sessionMenu || cur.sessionMenu?.sessionId !== target.sessionId) return;
      closeSessionMenu(true);
    } else {
      if (!cur.paletteOpen) return;
      closePalette(false);
    }
    update((s) => ({ ...s, openingChatWindow: target }));
    try {
      await openChatWindow(target);
    } catch {
      const now = ref.current;
      if (now.composerOwner === cur.composerOwner && sameChatWindowTarget(target, chatWindowTarget(now))) {
        pushToast('error', 'Could not open the chat window. Check that this chat is still available.');
      }
    } finally {
      update((s) => s.openingChatWindow === target ? { ...s, openingChatWindow: null } : s);
    }
  }

  function settingsWindowLocked(cur: AppState) {
    return !!cur.openCodeImport || settingsActionLocked(cur) || !!cur.permissionPending || cur.fast?.status === 'confirming' ||
      cur.renameOpen || !!cur.rewindTarget || !!cur.deleteTarget || !!cur.moveTarget;
  }

  const settingsWindow = useSettingsWindow(state.preferences, {
    readPreferences: () => ref.current.preferences,
    report: (message) => pushToast('error', message),
    accept: (action) => {
      if (settingsWindowLocked(ref.current)) return false;
      if (action.type === 'change') return updatePreferences(action.patch, true);
      openSettingsView(action.tab);
      return true;
    },
  });

  async function popOutSettings() {
    const cur = ref.current;
    if (!isTauri() || settingsWindowLocked(cur)) return;
    const inline = cur.view === 'settings';
    const tab: SettingsWindowTab = !inline ? 'appearance'
      : cur.settingsTab === 'preferences' ? 'layout'
      : cur.settingsTab === 'timeline' ? 'timeline' : 'appearance';
    if (!await settingsWindow.open(tab)) return;
    const now = ref.current;
    // Never discard an in-progress provider form or leave a new page the user
    // reached while the native window was being created.
    if (inline && ['preferences', 'timeline', 'appearance'].includes(cur.settingsTab) &&
        now.view === 'settings' && now.settingsTab === cur.settingsTab &&
        !settingsWindowLocked(now) && sameComposerOrigin(now.board, cur.board)) handleOpenWorkbench();
  }

  // --- View switching ------------------------------------------------------
  // Settings is controlled by App state so the model picker's footer can deep
  // link straight to Models / Providers; a normal open still starts on
  // Preferences (the pre-T18 behaviour).
  function openSettingsView(tab: SettingsTabId, reveal?: SettingHit) {
    if (isUpdateInFlight(ref.current.update.phase)) return;
    update((s) => ({
      ...s,
      view: 'settings',
      settingsTab: tab,
      settingsReveal: reveal && { ...reveal },
      modelPickerOpen: false,
      setupReconfigure: false,
      projectMenuAnchor: null,
      sessionMenu: null,
      worktreeMenuAnchor: null,
      worktreeCreateError: null,
      worktreeActionError: null,
    }));
    if (ref.current.phase === 'ready') {
      void refreshSettingsOverview();
      void refreshSettingsSetup();
      void refreshHomeOverview(true);
      if (tab === 'worktrees') void refreshWorktrees(true);
    }
    // Remote status is independent of the runtime phase (the Server page shows
    // a read-only note when not ready, but the server status is still useful).
    void refreshRemoteStatus();
  }

  function handleOpenSettings() {
    openSettingsView('preferences');
  }

  function handleOpenWorkbench() {
    if (isUpdateInFlight(ref.current.update.phase)) return;
    if (
      ref.current.pendingDelete !== null &&
      ref.current.board.activeSessionId !== null &&
      ref.current.pendingDelete.hiddenIds.includes(ref.current.board.activeSessionId)
    ) {
      pushToast('info', 'Session deleted.');
      return;
    }
    const entryFocus = sessionEntryFocus();
    update((s) => ({
      ...s,
      view: 'workbench',
      setupReconfigure: false,
      followLatest: true,
      showJump: false,
      ...entryFocus(s, s.board.activeSessionId),
    }));
  }

  // Re-open guided setup from Settings while the runtime is already running:
  // switch provider, rotate an API key or choose another default model.
  function openProviderSetup(fromComposer: boolean, action?: ProviderAction) {
    const cur = ref.current;
    if (!fromComposer && (cur.view !== 'settings' || settingsWindowLocked(cur) || providerSetupBusy(cur))) return;
    if (action && (cur.settingsTab !== 'providers' || cur.preferences.activeTabId !== state.preferences.activeTabId ||
        cur.composerOwner !== state.composerOwner || !sameSetupDraft(state, cur.board) ||
        (action !== 'custom' && (cur.settingsSetupLoading || cur.settingsSetupError ||
          !cur.settingsSetup || setupWorkspaceKey(cur.settingsSetup) !== cur.board.workspacePath ||
          !cur.settingsSetup.providers.includes(action))))) {
      pushToast('info', 'The provider list changed. Choose a provider again.');
      void refreshSettingsSetup();
      return;
    }
    if (
      cur.phase !== 'ready' ||
      cur.setupReconfigure ||
      cur.board.busy ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase)
    ) {
      return;
    }
    update((s) => ({
      ...s,
      view: 'workbench',
      setupReconfigure: true,
      setupFromComposer: fromComposer,
      setupDestination: action ? { action, workspace: cur.board.workspacePath } : undefined,
      settingsReveal: undefined,
      workspaceDock: closeWorkspaceDockTab(s.workspaceDock, 'inspector'),
      followLatest: true,
      showJump: false,
    }));
  }

  function cancelSetupReconfigure() {
    if (!ref.current.setupReconfigure || ref.current.setupDestination !== state.setupDestination) return;
    const fromComposer = ref.current.setupFromComposer;
    update((s) => ({
      ...s,
      setupReconfigure: false,
      setupReturn: s.setupDestination ? { target: s.setupDestination, interrupted: false } : undefined,
      view: fromComposer ? 'workbench' : 'settings',
      focusSignal: s.focusSignal + 1,
    }));
    if (!fromComposer && ref.current.phase === 'ready') {
      void refreshSettingsOverview();
      void refreshSettingsSetup();
      void refreshHomeOverview(true);
    }
  }


  // --- T28 integrated terminal ---------------------------------------------
  // ⌘J / Ctrl+J, the composer terminal button and the palette's Toggle
  // terminal command all go through here. The panel lives in the workbench
  // (including the new-thread stage); from Home/Search/Settings the toggle
  // brings the workbench forward and opens the terminal, matching the way
  // OpenCode's bottom panel belongs to the active tab.
  function newTerminalPanel(anchor?: HTMLElement | null) {
    const cur = ref.current;
    const workspace = cur.board.workspacePath;
    if (!workspace.trim() || settingsActionLocked(cur) || cur.worktreeBusy || cur.pendingSessionId !== null ||
        cur.board.activeSessionId !== (cur.board.activeSession?.id ?? null) || cur.permissionPending || cur.board.permissions.length || cur.fileViewerOpen ||
        cur.quickOpenOpen || cur.modelPickerOpen || cur.sessionMenu || cur.projectMenuAnchor ||
        cur.worktreeMenuAnchor || getContextMenuRequest()) return;
    // A cold panel already starts exactly one PTY when ready. Never queue
    // an extra spawn to run after a late import, close or project switch.
    rememberPanel('terminal', anchor);
    createTerminalRef.current?.(workspace);
    update((s) => ({ ...s, view: 'workbench', terminalOpen: true }));
  }

  function closeTerminalPanel() {
    if (!ref.current.terminalOpen) return;
    // DeferredPanels also cancels stale cold loads after unmounting the
    // placeholder. Such cleanup is not a user dismissal.
    const visible = !!document.querySelector('.terminal-panel:not(.is-hidden):not([hidden])');
    update((s) => ({ ...s, terminalOpen: false }));
    returnFromPanel('terminal', document.querySelector('[data-terminal-toggle]'), visible);
  }

  function toggleTerminalPanel(anchor?: HTMLElement | null) {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    if (cur.view === 'workbench' && cur.terminalOpen) {
      closeTerminalPanel();
      return;
    }
    rememberPanel('terminal', anchor);
    update((s) => ({ ...s, view: 'workbench', terminalOpen: true }));
  }

  /** Explicit reload is bound to the chat that requested it. Ordinary event
   * reconciliation uses the cached runtime, including after a failed reload. */
  async function handleReloadWorkspace() {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    if (selectionBusy(cur.board)) {
      pushToast('warning', 'Wait for the running turn to finish before reloading settings.');
      return;
    }
    if (
      cur.resyncing || resyncInFlightRef.current || cur.workspaceBusy ||
      cur.pendingSessionId !== null || cur.selection || cur.switchingEffort ||
      isUpdateInFlight(cur.update.phase)
    ) {
      pushToast('info', 'Another workspace update is in progress. Try again in a moment.');
      return;
    }
    if (!(await syncWorkspace(true, true))) return;
    const current = () => ref.current.phase === 'ready' &&
      sameComposerOrigin(cur.board, ref.current.board);
    if (!current()) return;
    await refreshPendingQuestions();
    if (!current()) return;
    void refreshPendingSecretRequests();
    void refreshComposerMenu(true);
    pushToast('success', 'Workspace settings reloaded.');
  }

  /** T32/T72: close the Files tab, preserving a successful edit when requested. */
  function closeFilesPanel(restoreFocus = true) {
    if (!dockTabOpen(ref.current.workspaceDock, 'files')) return;
    update((s) => {
      const next = closeWorkspaceDockTab(s.workspaceDock, 'files');
      return next === s.workspaceDock ? s : { ...s, workspaceDock: next };
    });
    returnFromPanel('dock', filesButtonRef.current, restoreFocus);
  }

  /** T32/T72: toggle the Files tab (header button, ⌘\, palette). */
  function toggleFilesPanel(anchor?: HTMLElement | null) {
    if (reviewCommentBlocksFiles()) return;
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.setupReconfigure) return;
    if (cur.view === 'workbench' && dockTabOpen(cur.workspaceDock, 'files')) {
      closeFilesPanel(true);
      return;
    }
    rememberPanel('dock', anchor);
    update((s) => ({
      ...s,
      view: 'workbench',
      workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'files'),
    }));
  }

  /** T32: Open in editor with a short error toast; never throws. */
  async function handleOpenInEditor(path: string | null, editorId: string | null) {
    if (isExternalTerminal(editorId)) {
      const current = ref.current;
      const workspace = state.board.workspacePath;
      if (!workspace || current.board.workspacePath !== workspace || current.workspaceBusy ||
          current.pendingSessionId || current.resyncing || current.phase !== 'ready' ||
          current.openInEditors !== state.openInEditors ||
          !current.openInEditors.some((entry) => entry.id === editorId && entry.available)) return;
      try {
        await openInTerminal(path, editorId, workspace);
      } catch (reason: unknown) {
        if (ref.current.board.workspacePath === workspace) {
          pushToast('error', describeError(reason) || 'Could not open the terminal.');
        }
      }
      return;
    }
    try {
      const notice = selectionNotice(await openInEditor(path, editorId));
      if (notice) pushToast('info', notice);
    } catch (reason: unknown) {
      const message = describeError(reason);
      if (message.includes('Unknown editor')) {
        update((s) => ({
          ...s,
          openInEditors: [...FALLBACK_OPEN_IN_EDITORS],
        }));
        pushToast('error', OPEN_IN_INVALID_EDITOR_TOAST);
      } else {
        pushToast('error', `${openInFailureToast(editorId ?? '')} ${message}`.trim());
      }
    }
  }

  /** T32: reveal a workspace file/folder (or the root when path is null). */
  async function handleRevealInFiles(path: string | null) {
    try {
      const notice = selectionNotice(await revealInFileManager(path));
      if (notice) pushToast('info', notice);
    } catch (reason: unknown) {
      pushToast('error', `${revealFailureToast(PLATFORM)} ${describeError(reason)}`.trim());
    }
  }

  // --- Global shortcuts (T39 editable keymap + fixed keys) -----------------
  // Editable actions resolve from the effective keymap: platform defaults
  // (mod+k / mod+shift+p palette · mod+' model picker · mod+shift+f Search
  // sessions · mod+b Home · mod+t / mod+n new session · mod+, Settings · mod+o
  // / mod+shift+o project switcher · mod+shift+d cycle variant · mod+. /
  // mod+shift+. Build/Plan · mod+shift+a auto-accept · mod+alt+b / mod+shift+r
  // review · mod+j / ctrl+` terminal · mod+\ Files · mod+p Quick Open · mod+f
  // find · alt+up/down sessions · Ctrl+R rename · mod+shift+s archive ·
  // ctrl+l focus composer · mod+alt+arrow / ctrl+tab tabs …) plus persisted
  // per-action overrides. The old hardcoded default chords are gone: a rebound or unbound
  // action no longer fires its default, and old default chords are swallowed
  // so the WebView never prints/reloads/closes in their place.
  //
  // Fixed keys stay hardcoded and are labelled `Fixed` in Settings:
  // Esc (close overlays / stop turn / cancel recording) · Ctrl+G (stop turn
  // outside the find bar; ⌘G / ⇧⌘G step find while it is open) · mod+= / mod+-
  // / mod+0 zoom · mod+1…mod+9 tab selection · composer menu `/`, `@`, Esc · terminal-local
  // copy/paste. Mod = Meta on macOS and Ctrl elsewhere; Ctrl+R stays Control+R
  // on every platform (Cmd+R on macOS is swallowed so the WebView never reloads).
  function handleKeydown(event: KeyboardEvent, sequenceAction?: KeymapActionId) {
    const cur = ref.current;
    if (event.defaultPrevented || cur.phase !== 'ready' || cur.secretEditor || cur.sideQuestion || cur.goalSession || cur.setupFromComposer) return;
    // An IME composition owns the key event; never resolve shortcuts mid-compose.
    if (event.isComposing || event.keyCode === 229 || event.getModifierState?.('AltGraph') ||
        /^(Dead|Process|Unidentified|Compose)$/.test(event.key)) return;
    const mod = event.metaKey || event.ctrlKey;
    const key = event.key.toLowerCase();
    if (key === 'escape' && event.target instanceof Element && event.target.closest('.composer-context-preview')) return;
    if (cur.importing) {
      if (key === 'escape' && !mod && !event.altKey && !event.shiftKey && !cur.importing.committing) {
        event.preventDefault();
        finishImport(cur.importing);
      } else if (mod && !['a', 'c'].includes(key)) event.preventDefault();
      return;
    }
    if (cur.projectNameTarget) {
      if (mod && !['a', 'c', 'v', 'x', 'y', 'z'].includes(key)) event.preventDefault();
      return;
    }
    const keymap = keymapFor(cur);
    if (!sequenceAction && navigationKeys.begin(event, keymap)) return;
    const action = sequenceAction ?? resolveKeymapAction(event, keymap, IS_MAC_PLATFORM);
    if (action !== 'closeTab' && !['Control', 'Meta', 'Alt', 'Shift'].includes(event.key)) {
      panelClosedAt.current = null;
    }

    // Only tab and session anchors own section undo. Archive history also
    // works from the workbench itself, leaving editors and native forms alone.
    const redoKey = !IS_MAC_PLATFORM && key === 'y' && !event.shiftKey;
    if (!action && (key === 'z' || redoKey) && !event.altKey &&
        (IS_MAC_PLATFORM ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey)) {
      const anchor = event.target;
      if (!(anchor instanceof HTMLElement) || document.activeElement !== anchor ||
          anchor.closest('form,input,textarea,select,[contenteditable],[role="textbox"],[role="combobox"],' +
            '[role="searchbox"],[role="dialog"],.xterm,.cm-editor,.monaco-editor') ||
          document.querySelector('[role="menu"], [aria-modal="true"], .dropdown-menu, .composer-popup, .prompt-history')) return;
      const direction = event.shiftKey || redoKey ? 'redo' : 'undo';
      const row = anchor.closest<HTMLElement>('[role=tab][data-tab-id], .session-row[data-session-id], .tab-section-heading');
      const workspace = row?.dataset.sectionId
        ? cur.tabSections.find((s) => s.id === row.dataset.sectionId)?.workspace
        : row && sectionOwnersFor(cur).get(row.dataset.sessionId ?? '')?.workspace;
      const offer = workspace ? sectionOffer(cur, workspace, direction) : undefined;
      const safe = anchor === document.body || row ||
        anchor.closest('.app-sidebar,.workbench-scroll,[data-archive-action]');
      const batch = safe && cur.view !== 'search' && !archiveBlocked(cur) && archiveHistory.latest(direction);
      if (batch && (!offer || batch.sectionToken >= offer.token)) {
        event.preventDefault();
        if (!event.repeat) void replayArchive(batch, direction);
      } else if (offer) {
        event.preventDefault();
        if (!event.repeat) replaySections(offer, anchor);
      }
      return;
    }

    if (cur.openCodeImport || cur.secretReview || cur.pinFolderDialog || cur.snoozeDialog || cur.tabSectionDialog ||
        cur.workspaceAccessDialog || cur.usageSession || cur.workspaceStats || cur.diagnostics ||
        cur.artifactLibrary || cur.sessionJobs || cur.workerActivity ||
        cur.fast?.status === 'confirming') {
      if (mod && !['a', 'c'].includes(key)) event.preventDefault();
      return;
    }
    if (cur.mcpPickerOpen) {
      if (event.key === 'Escape' || action === 'manageMcp') {
        event.preventDefault();
        closeMcpPicker();
      }
      return;
    }
    if (cur.messageNavSession !== null) {
      if (event.key === 'Escape') {
        event.preventDefault();
        closeMessageNav();
      }
      return;
    }
    // The palette is modal: only its own search field (or the fallback Esc
    // below) handles keys; no shell shortcut fires behind it.
    if (cur.paletteOpen) {
      const mode = matchesClosedSearch(event, IS_MAC_PLATFORM) ? 'closed'
        : action === 'openProject' ? 'quick' : action === 'selectProject' ? 'projects'
        : action === 'searchCommands' ? 'commands' : action === 'commandPalette' ? 'all' : null;
      if (mode) {
        event.preventDefault();
        if (event.repeat) return;
        if (mode === cur.paletteMode) closePalette(true);
        else switchPalette(mode);
        return;
      }
      if (event.key === 'Escape' && !mod && !event.altKey && !event.shiftKey) {
        event.preventDefault();
        closePalette(true);
      }
      return;
    }
    // The model picker is modal too: its search field/dialog owns arrows,
    // Enter, Tab and Esc; the fallback Esc below still closes it if focus
    // somehow left the dialog. No shell shortcut fires behind it.
    if (cur.modelPickerOpen) {
      if (event.key === 'Escape' && !mod && !event.altKey && !event.shiftKey) {
        event.preventDefault();
        closeModelPicker(true);
      }
      return;
    }

    // T17: Quick Open and the read-only file viewer are modal overlays; their
    // own capture handlers own Esc/Tab/arrows/Enter, so no shell shortcut may
    // fire behind them.
    if (cur.quickOpenOpen || cur.fileViewerOpen || action === 'addFileSelection') {
      // The viewer handled its own keys in capture. A suspended viewer or a
      // rebound close must never pass the native window-close chord through.
      const chord = chordFromEvent(event, IS_MAC_PLATFORM);
      if (chord === 'Mod+W' || chord === 'Mod+Alt+W') event.preventDefault();
      return;
    }

    // T17 in-session find: while the find bar is open it owns Esc (close before
    // it can stop a turn), the effective find action (re-focus/select the
    // query) and the fixed mod+g / shift+mod+g find next/previous chords
    // (wrapping). Ctrl+G outside find stays OpenCode's prompt.stop below.
    // While typing inside the find bar, other shell shortcuts are suppressed
    // (normal text editing keys still work).
    if (cur.findOpen) {
      const inFindBar =
        event.target instanceof Element && event.target.closest('.find-bar') !== null;
      if (action === 'findInSession') {
        event.preventDefault();
        focusFindInput();
        return;
      }
      if (event.key === 'Escape' && !mod && !event.altKey && !event.shiftKey) {
        event.preventDefault();
        closeFind();
        return;
      }
      if (matchesFixedFindPrevious(event, IS_MAC_PLATFORM)) {
        event.preventDefault();
        stepFind(-1);
        return;
      }
      if (matchesFixedFindNext(event, IS_MAC_PLATFORM)) {
        event.preventDefault();
        stepFind(1);
        return;
      }
      if (inFindBar) {
        if (action !== null) {
          event.preventDefault();
          return;
        }
        if (
          mod &&
          key !== 'a' &&
          key !== 'c' &&
          key !== 'v' &&
          key !== 'x' &&
          key !== 'z'
        ) {
          event.preventDefault();
          return;
        }
      }
    }

    // Permission/workspace/rename/delete/rewind/move dialogs own their Escape/Tab handling.
    if (
      cur.renameOpen ||
      cur.deleteTarget !== null ||
      cur.rewindTarget !== null ||
      cur.moveTarget !== null
    ) {
      return;
    }

    // The modal viewer handles file and direct session close in capture.
    // Preserve shell keys in xterm. Only terminal chrome can dismiss the
    // panel here, and hiding it never terminates a live PTY.
    const terminalFocus = isTerminalFocusTarget(event.target);
    const terminalChrome = terminalFocus && event.target instanceof Element &&
      !!event.target.closest('.terminal-tabstrip, .terminal-resize-handle');
    if ((action === 'closeTab' || action === 'closeSessionTab') && (!terminalFocus || terminalChrome)) {
      event.preventDefault();
      // Match OpenCode's 500 ms quiet period after the last panel closes.
      // Separate presses also count. An explicit session close always bypasses it.
      if (action === 'closeTab' && panelClosedAt.current !== null) {
        const now = performance.now();
        const elapsed = now - panelClosedAt.current;
        panelClosedAt.current = null;
        if (elapsed >= 0 && elapsed < 500) {
          panelClosedAt.current = now;
          return;
        }
      }
      if (event.repeat || cur.view !== 'workbench' || settingsActionLocked(cur) ||
          cur.worktreeBusy || cur.permissionPending || cur.sessionMenu || cur.projectMenuAnchor ||
          cur.worktreeMenuAnchor || getContextMenuRequest() ||
          document.querySelector('.composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu, [aria-modal="true"]')) return;
      if (action === 'closeTab' && terminalChrome) {
        onCloseTerminalPanelStable();
        if (cur.terminalOpen) panelClosedAt.current = performance.now();
      } else if (action === 'closeTab' && cur.workspaceDock.open) {
        closeDock();
        if (!ref.current.workspaceDock.open) panelClosedAt.current = performance.now();
      } else {
        closeActiveSessionTab();
      }
      return;
    }

    if (action === 'newTerminal') {
      if (document.querySelector('.composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu, [role="menu"], [aria-modal="true"]')) return;
      if (!terminalFocus && event.target instanceof Element &&
          event.target.closest('input, select, textarea, [contenteditable], [role="textbox"]') &&
          !event.target.matches('.composer-input')) return;
      event.preventDefault();
      if (!event.repeat) newTerminalPanel();
      return;
    }

    // T28: while focus is inside the terminal panel the terminal owns the
    // keyboard — Ctrl+C/D/R/L, Esc, arrows and plain letters go to the shell.
    // Terminal-local shortcuts (including an optional leader) run inside the
    // panel before this handler. Only the terminal toggle stays active here.
    // Typing must never trigger an unrelated command or stop a turn.
    if (terminalFocus) {
      if (action === 'toggleTerminal') {
        event.preventDefault();
        if (!event.repeat) toggleTerminalPanel();
        return;
      }
      // Swallow suspended app chords so the WebView cannot reload/print/find
      // and the browser cannot switch tabs. Keys xterm already handled arrive
      // with `defaultPrevented` and returned at the top of this handler.
      if (mod && !event.altKey && SUSPENDED_TERMINAL_KEYS.has(key)) {
        event.preventDefault();
      }
      if (event.ctrlKey && !event.metaKey && !event.altKey && event.key === 'Tab') {
        event.preventDefault();
      }
      return;
    }

    // Keep macOS Cmd+B and user-assigned chords intact. On Windows, Ctrl+B
    // returns to its usual Home action as soon as the foreground shell exits.
    if (key === 'b' && event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey &&
      (action === null || (action === 'toggleHome' && !cur.preferences.keymapOverrides?.toggleHome)) &&
      !cur.findOpen && !cur.sessionMenu && !cur.projectMenuAnchor && !cur.worktreeMenuAnchor &&
      !document.querySelector('.composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu, [aria-modal="true"]')) {
      const target = shellTarget(cur);
      if (target) {
        event.preventDefault();
        if (!event.repeat) void moveShellsToBackground(target);
        return;
      }
    }

    // T72: Review is a non-modal tab of the unified dock, so it no longer
    // suspends every shell shortcut. While focus is inside the Review tab its
    // own handler owns ↑/↓/Home/End/Enter and Esc (restore full width first,
    // then close the dock); dock tab shortcuts (toggleReview / toggleBrowser /
    // toggleFiles) and the rest of the shell keep working from anywhere.
    // T61: an expanded Review still consumes the first Esc from anywhere.
    if (
      event.key === 'Escape' &&
      !mod &&
      !event.altKey &&
      !event.shiftKey &&
      cur.workspaceDock.open &&
      cur.workspaceDock.tab === 'review' &&
      cur.workspaceDock.expanded &&
      currentPermission(cur.board.permissions) === null &&
      !cur.workspaceOpen
    ) {
      event.preventDefault();
      collapseReview();
      return;
    }

    // T22 next / previous tab (defaults Ctrl+Tab / Ctrl+Shift+Tab; editable).
    // Keeps its old guards: never behind a permission/workspace modal or an
    // open project/worktree/session/composer menu. ⌘Tab is left to the OS and
    // is reserved from binding.
    if (action === 'nextTab' || action === 'prevTab') {
      if (cur.workspaceOpen || currentPermission(cur.board.permissions) !== null) return;
      if (
        cur.projectMenuAnchor !== null ||
        cur.worktreeMenuAnchor !== null ||
        cur.sessionMenu !== null ||
        document.querySelector('.composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu')
      ) {
        return;
      }
      event.preventDefault();
      void switchTabByKey({ step: action === 'prevTab' ? -1 : 1 }, keymap);
      return;
    }

    // Esc: close the palette (above), otherwise stop a running turn like
    // OpenCode's prompt.stop. Composer popups, dropdowns, the project menu and
    // template dialogs handle Escape first and stop propagation; a modal that
    // reaches here is left to its own handler.
    if (event.key === 'Escape' && !mod && !event.altKey && !event.shiftKey) {
      if (currentPermission(cur.board.permissions) !== null || cur.workspaceOpen) return;
      // T72: focus on a top-right dock control (trigger or the dock toggle)
      // closes the dock on Esc, matching the old drawer affordance even when
      // focus has not moved into the dock itself.
      const escapeTarget = event.target instanceof Element ? event.target : null;
      if (
        cur.workspaceDock.open &&
        escapeTarget !== null &&
        escapeTarget.closest('.dock-trigger-group') !== null
      ) {
        event.preventDefault();
        closeDock(true);
        return;
      }
      // T43: while the agent is waiting for an answer, Escape must never stop
      // the turn by accident. Skip is the explicit decline; Stop (button or
      // Ctrl+G) still cancels the turn and clears the question.
      if (cur.questions.pending.length > 0) return;
      // T111: the masked secret modal handles Esc itself (skip); the same
      // never-accidentally-stop-turn guard applies.
      if (cur.secretRequests.pending.length > 0) return;
      if (draftRead.current?.current()) {
        event.preventDefault();
        draftRead.current.release();
        draftRead.current = null;
        return;
      }
      if (cur.board.busy && !cur.board.cancelling) {
        event.preventDefault();
        void handleCancel();
      }
      return;
    }

    // Ctrl+G: OpenCode's Emacs-style prompt.stop on macOS, extended here to
    // every platform. Stops a running turn only when no modal/popup owns the
    // screen (the palette, composer popups, dropdowns and menus handle their
    // own keys); it never opens or closes anything else. On non-mac platforms
    // Mod+G is the same physical chord (and find next takes precedence while
    // the find bar is open, handled above).
    if (matchesFixedStopTurn(event, IS_MAC_PLATFORM)) {
      if (
        // A context menu dismisses in capture. The original key target
        // still identifies the menu even after it has been unmounted.
        (event.target instanceof Element && event.target.closest('[role="menu"], [aria-modal="true"]')) ||
        currentPermission(cur.board.permissions) !== null ||
        cur.workspaceOpen ||
        cur.modelPickerOpen ||
        cur.projectMenuAnchor !== null ||
        cur.worktreeMenuAnchor !== null ||
        cur.sessionMenu !== null ||
        cur.setupReconfigure ||
        // An inline queue can stay visible while editing the main prompt.
        (event.target instanceof Element && !!event.target.closest('.followup-queue')) ||
        // Composer popovers/dropdowns own their keys locally; never stop the
        // running turn out from under an open overlay.
        document.querySelector(
          '.composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu, .followup-queue-edit-input',
        )
      ) {
        return;
      }
      event.preventDefault();
      if (cur.board.busy && !cur.board.cancelling) {
        void handleCancel();
      }
      return;
    }

    const busyGuard =
      currentPermission(cur.board.permissions) !== null ||
      cur.workspaceOpen ||
      cur.modelPickerOpen ||
      cur.setupReconfigure ||
      cur.pendingSessionId !== null ||
      cur.resyncing ||
      isUpdateInFlight(cur.update.phase);

    if (action === 'workerSessions' || action === 'parentSession') {
      const target = event.target instanceof Element ? event.target : document.activeElement;
      if (busyGuard || event.repeat || workerNavigationBlocked(cur) ||
          target?.closest('input, select, textarea, [contenteditable], .xterm, [role="dialog"], [role="menu"]') ||
          document.querySelector('.composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu, [aria-modal="true"]')) return;
      const current = workerFamilyFor(cur);
      if (action === 'workerSessions' ? current.rows.length === 0 : !current.parent) return;
      event.preventDefault();
      if (action === 'workerSessions') browseWorkers();
      else openWorker(current.parent);
      return;
    }

    if (action === 'selectDraftWorkspace' || action === 'chooseDraftBranch') {
      if (busyGuard || event.repeat || event.getModifierState?.('AltGraph') ||
          /^(Dead|Process|Unidentified|Compose)$/.test(event.key)) return;
      const target = event.target instanceof Element ? event.target : document.activeElement;
      if (target?.closest('input, select, textarea:not(.composer-input), [contenteditable], .xterm, [role="dialog"], [role="menu"]') ||
          document.querySelector('.composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu, [aria-modal="true"]')) return;
      if (openDraftWorktree(action === 'selectDraftWorkspace' ? 'location' : 'branch')) event.preventDefault();
      return;
    }

    // Alt+Up / Alt+Down by default: previous / next top-level session in this
    // workspace (editable). Skipped inside text fields so it never steals
    // paragraph/word navigation, and blocked while a session row menu or busy
    // state owns the screen.
    if (action === 'previousSession' || action === 'nextSession') {
      if (busyGuard || cur.workspaceBusy || cur.sessionMenu !== null) return;
      const target = event.target;
      if (
        target instanceof HTMLElement &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)
      ) {
        return;
      }
      const nextId = adjacentSessionId(
        filterVisibleSessions(cur.board.sessions, cur.sessionUi, cur.board.activeSessionId, cur.pendingDelete?.hiddenIds),
        workerFamilyFor(cur).rows[0]?.rootId ?? cur.board.activeSessionId,
        action === 'previousSession' ? 'previous' : 'next',
        cur.sessionUi.pinned,
      );
      if (nextId === null) return;
      event.preventDefault();
      void handleSelectSession(nextId, { focusComposer: false });
      return;
    }

    // T66: Alt+Shift+Up / Alt+Shift+Down (defaults, editable) step through
    // unseen sessions — unread (T20) or waiting on a permission/question —
    // across every visible project, wrapping. Unlike Alt+Up/Down above this is
    // allowed while the composer owns focus: the whole point is to reach what
    // needs you from the workbench without clicking away first. Arrow defaults
    // stay native when the action is unbound (excluded from default swallow).
    if (action === 'previousUnseen' || action === 'nextUnseen') {
      if (busyGuard || cur.workspaceBusy || cur.sessionMenu !== null) return;
      event.preventDefault();
      navigateUnseen(action === 'previousUnseen' ? 'previous' : 'next');
      return;
    }

    // T30: Review pane toggle (defaults ⌥⌘B / ⇧⌘R on macOS, ⇧⌘R elsewhere).
    // Read-only, so it stays available while a turn is running; checked before
    // the generic action dispatch so the ⌥⌘B chord is not dropped.
    if (action === 'toggleReview') {
      if (busyGuard) return;
      event.preventDefault();
      if (!event.repeat) toggleReview();
      return;
    }

    // Fixed keys that remain hardcoded: tab 1–9 selection, interface zoom,
    // and the macOS Cmd+R reload swallow. They are reserved from binding, so
    // they can never collide with an editable action.
    const slot = action && slotForAction(action);
    if (slot) {
      // Unassigned Option+digit keys remain available for typing symbols.
      if (busyGuard || cur.view !== 'workbench' || event.repeat ||
          !cur.preferences.modelPresets.some((preset) => preset.slot === slot) ||
          document.querySelector('[aria-modal="true"]')) return;
      const target = event.target;
      if (target instanceof HTMLElement && (target.matches('input, select, textarea:not(.composer-input)') ||
          target.isContentEditable)) return;
      event.preventDefault();
      applyModelPreset(slot);
      return;
    }
    if (matchesClosedSearch(event, IS_MAC_PLATFORM)) {
      if (event.target instanceof Element && event.target.closest(
        'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="textbox"]',
      )) return;
      event.preventDefault();
      if (event.repeat || busyGuard || cur.sessionMenu || cur.projectMenuAnchor || cur.worktreeMenuAnchor ||
          document.querySelector('.composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu, [aria-modal="true"]')) return;
      showClosedSearch();
      return;
    }
    const fixedTab = fixedTabIndex(event, IS_MAC_PLATFORM);
    const zoomStep = fixedZoomStep(event, IS_MAC_PLATFORM);
    const swallowReload = matchesFixedReloadSwallow(event, IS_MAC_PLATFORM);
    if (action === null && fixedTab === null && zoomStep === null && !swallowReload) {
      if (event.key === 'F6' && !cur.findOpen && canUseWorkbenchOverlay() &&
          moveTranscriptFocus(event, scrollerRef.current, keymap)) return;
      // No screen shortcut matched. Swallow the old default chords of editable
      // actions so an unbound/rebound key never falls through to the WebView
      // (native find/print/close/reload) — the old binding simply does nothing.
      const chord = chordFromEvent(event, IS_MAC_PLATFORM);
      if (chord !== null && defaultSwallowChords(IS_MAC_PLATFORM).has(chord)) {
        event.preventDefault();
      } else {
        composeInput.key(event);
      }
      return;
    }

    // A shell shortcut closes the row action menu before acting on the shell.
    if (cur.sessionMenu !== null) closeSessionMenu(false);

    // T22: ⌘1…⌘9 / Ctrl+1…9 select a tab by index (fixed).
    if (fixedTab !== null) {
      event.preventDefault();
      void switchTabByKey({ index: fixedTab }, keymap);
      return;
    }
    // mod+= / mod+- / mod+0 interface zoom (fixed; Shift turns them into + / _).
    if (zoomStep !== null) {
      event.preventDefault();
      stepZoom(zoomStep);
      return;
    }
    // Cmd+R on macOS is swallowed so the WebView never reloads (fixed).
    if (swallowReload) {
      event.preventDefault();
      return;
    }
    if (action === null) return;

    switch (action) {
      case 'toggleTerminal': {
        // Available from any shell view (brings the workbench forward), with
        // no busyGuard — the terminal stays reachable during a running turn.
        event.preventDefault();
        if (!event.repeat) toggleTerminalPanel();
        return;
      }
      case 'goBack':
      case 'goForward':
      case 'manageMcp':
      case 'manageProviders': {
        event.preventDefault();
        if (event.repeat || busyGuard || navigationLocked(cur) ||
            document.querySelector('[aria-modal="true"]')) return;
        if (action === 'manageMcp') {
          openMcpPicker(document.activeElement instanceof HTMLElement ? document.activeElement : null);
        } else if (action === 'manageProviders') {
          openSettingsView('providers');
        } else {
          void navigateHistory(action === 'goBack' ? 'back' : 'forward');
        }
        return;
      }
      case 'renameSession': {
        // Default Ctrl+R (Control on every platform, matching OpenCode).
        event.preventDefault();
        if (busyGuard || cur.workspaceBusy) return;
        if (cur.board.activeSessionId === null) {
          pushToast('info', 'Start a conversation before renaming.');
          return;
        }
        handleOpenRename();
        return;
      }
      case 'archiveSession': {
        // OpenCode `session.archive` (⇧⌘S): the same archive/unarchive action
        // as the session row menu, on the active session. Subagent children
        // are not listed in the sidebar/Home/Search and the row menu omits
        // Archive for them, so the shortcut does too. Nothing is deleted.
        event.preventDefault();
        if (busyGuard || cur.workspaceBusy) return;
        const active = cur.board.activeSession;
        if (active === null || cur.board.activeSessionId === null) {
          pushToast('info', 'Start a conversation before archiving.');
          return;
        }
        if (active.parent_id !== null) {
          pushToast('info', 'Subagent sessions can’t be archived.');
          return;
        }
        handleToggleArchived(active.id);
        return;
      }
      case 'reopenClosedTab': {
        event.preventDefault();
        if (!event.repeat) void reopenClosedTab();
        return;
      }
      case 'toggleSidebar': {
        event.preventDefault();
        toggleSidebar();
        return;
      }
      case 'toggleBrowser': {
        if (busyGuard) return;
        event.preventDefault();
        if (!event.repeat) toggleBrowser();
        return;
      }
      case 'commandPalette':
      case 'searchCommands':
      case 'openProject':
      case 'selectProject': {
        event.preventDefault();
        if (busyGuard || event.repeat) return;
        openPalette(action === 'openProject' ? 'quick' : action === 'selectProject' ? 'projects'
          : action === 'searchCommands' ? 'commands' : 'all');
        return;
      }
      case 'togglePromptMode': {
        if (busyGuard || cur.view !== 'workbench') return;
        event.preventDefault();
        if (event.repeat) return;
        if (cur.shellMode) exitShell();
        else if (!enterShell()) pushToast('info', shellModeBlocked(cur) ?? 'Shell unavailable');
        return;
      }
      case 'focusComposer': {
        // OpenCode `input.focus`: Ctrl+L brings the prompt forward from any
        // view, exactly like the palette's Focus composer command.
        if (busyGuard) return;
        event.preventDefault();
        update((s) => ({
          ...s,
          view: 'workbench',
          setupReconfigure: false,
          focusSignal: s.focusSignal + 1,
        }));
        return;
      }
      case 'searchSessions': {
        if (busyGuard) return;
        event.preventDefault();
        handleOpenSearch('');
        return;
      }
      case 'attachReference': {
        if (busyGuard || !isTauri() || !attachReferenceRef.current || !primaryComposerAvailable(cur) ||
            document.hidden || document.querySelector('[aria-modal="true"], [role="menu"], .dropdown-menu')) return;
        const active = document.activeElement;
        event.preventDefault();
        if (!event.repeat) attachReferenceRef.current(active instanceof HTMLElement && active !== document.body ? active : null);
        return;
      }
      case 'attachFile': {
        if (busyGuard || attachFileBlocked(cur)) return;
        event.preventDefault();
        if (!event.repeat) void attachFileRef.current?.();
        return;
      }
      case 'toggleAutoAccept': {
        if (busyGuard) return;
        event.preventDefault();
        toggleAutoAcceptPermissions();
        return;
      }
      case 'cycleVariant': {
        if (busyGuard || effortBlocked(cur)) return;
        event.preventDefault();
        if (!event.repeat) cycleReasoningVariant();
        return;
      }
      case 'jumpMessage':
      case 'previousMessage':
      case 'nextMessage': {
        if (busyGuard || cur.workspaceBusy || !cur.board.activeSessionId || !canUseWorkbenchOverlay() ||
            cur.findOpen || cur.secretRequests.pending.length || cur.questions.pending.length ||
            event.getModifierState('AltGraph')) return;
        // Leave editing chords and international Ctrl+Alt character entry to native fields.
        if (event.target instanceof HTMLElement &&
            (event.target.isContentEditable || event.target.closest('input, textarea, select'))) return;
        event.preventDefault();
        if (action === 'jumpMessage') openMessageNav(document.activeElement);
        else navigatePrompt(cur.board.activeSessionId, action === 'previousMessage' ? -1 : 1);
        return;
      }
      case 'findInSession': {
        if (cur.view === 'settings' && !document.querySelector('[aria-modal="true"]')) {
          const input = document.getElementById('settings-search-input');
          if (input instanceof HTMLInputElement) {
            event.preventDefault();
            input.focus();
            input.select();
          }
          return;
        }
        // Outside the find bar (the open-find case is handled above).
        if (cur.view === 'workbench' && cur.phase === 'ready' && !cur.setupReconfigure) {
          event.preventDefault();
          openFind();
        }
        return;
      }
      case 'quickOpen': {
        if (cur.view === 'workbench' && cur.phase === 'ready' && !cur.setupReconfigure) {
          event.preventDefault();
          openQuickOpen();
        }
        return;
      }
      case 'toggleFiles': {
        event.preventDefault();
        if (!event.repeat) toggleFilesPanel();
        return;
      }
      case 'pickModel': {
        if (busyGuard) return;
        event.preventDefault();
        // Leave no shell popover behind the composer picker.
        update((s) =>
          s.projectMenuAnchor === null &&
          s.worktreeMenuAnchor === null &&
          s.sessionMenu === null
            ? s
            : {
                ...s,
                projectMenuAnchor: null,
                worktreeMenuAnchor: null,
                worktreeCreateError: null,
                worktreeActionError: null,
                sessionMenu: null,
              },
        );
        openModelPicker();
        return;
      }
      case 'toggleHome': {
        if (busyGuard) return;
        event.preventDefault();
        toggleHomeView();
        return;
      }
      case 'newSession': {
        if (busyGuard) return;
        event.preventDefault();
        update((s) =>
          s.projectMenuAnchor === null && s.worktreeMenuAnchor === null
            ? s
            : {
                ...s,
                projectMenuAnchor: null,
                worktreeMenuAnchor: null,
                worktreeCreateError: null,
                worktreeActionError: null,
              },
        );
        void handleNewSession();
        return;
      }
      case 'openSettings': {
        if (busyGuard) return;
        event.preventDefault();
        handleOpenSettings();
        return;
      }
      case 'cycleAgent':
      case 'reverseCycleAgent': {
        // T65: OpenCode `agent.cycle` / `agent.cycle.reverse` (Mod+. / Mod+Shift+.).
        // Own overlay/busy policy: no-op with no toast when no custom primary
        // agents exist; a clean refusal toast while busy; never runs behind a
        // modal or during a workspace/session transition.
        if (
          cur.workspaceOpen ||
          cur.setupReconfigure ||
          cur.pendingSessionId !== null ||
          cur.resyncing ||
          isUpdateInFlight(cur.update.phase) ||
          currentPermission(cur.board.permissions) !== null
        ) {
          return;
        }
        event.preventDefault();
        if (!event.repeat) cycleAgent(action === 'reverseCycleAgent');
        return;
      }
      default:
        return;
    }
  }

  // Stable callbacks for the memoized shell children (Sidebar, Composer,
  // Inspector). Each wrapper forwards to the handler defined above, which
  // reads live state through `ref.current`; a new closure per App render would
  // defeat React.memo on every streaming flush.
  const onCloseBrowserStable = useCallback(() => closeBrowser(true), []);
  // Keep the originating workspace and editor list for terminal launch guards.
  // Opening a file still checks the current session before and after the read.
  const fileMentionRef = useRef<((path: string) => FileMentionTarget | null) | null>(null);
  const prepareFileMention = useCallback<PrepareFileMention>((source, workspace, path) => {
    const target = fileMentionRef.current?.(path);
    if (!target) return null;
    const { composerOwner, composerRevision, selectionRevision, filesWatchTick, reviewRefreshKey } = ref.current;
    const epoch = fileMentionEpoch.current;
    const current = () => {
      const s = ref.current;
      return epoch === fileMentionEpoch.current && s.composerOwner === composerOwner &&
        s.composerRevision === composerRevision && s.selectionRevision === selectionRevision &&
        (source === 'files' ? s.filesWatchTick === filesWatchTick : s.reviewRefreshKey === reviewRefreshKey) &&
        s.board.workspacePath === workspace && dockTabOpen(s.workspaceDock, source) && primaryComposerAvailable(s) &&
        !sendInFlightRef.current && !mcpPromptBusyRef.current && !document.hidden &&
        !document.querySelector('[aria-modal="true"]') && target.current();
    };
    if (!current()) return null;
    return {
      card: target.card,
      current,
      insert() {
        if (!current()) return;
        const prior = ref.current;
        target.insert();
        const next = ref.current;
        // In compact windows the dock covers the entire draft. Reveal the
        // successful edit without moving focus back to a header button.
        if (next.draft !== prior.draft && next.composerOwner === prior.composerOwner &&
            next.workspaceDock === prior.workspaceDock &&
            window.matchMedia?.('(max-width: ' + WORKSPACE_DOCK_OVERLAY_BREAKPOINT + 'px)').matches) {
          closeDock(false);
        }
      },
    };
  }, []);

  const filePanelActions = useMemo(() => ({
    onClose: () => closeFilesPanel(true),
    canCopyPath() {
      const cur = ref.current;
      return dockTabOpen(cur.workspaceDock, 'files') && canUseWorkbenchOverlay() &&
        !cur.workspaceBusy && !cur.navigating && !cur.fileViewerOpen && !cur.quickOpenOpen &&
        !cur.questions.pending.length && !cur.secretRequests.pending.length &&
        cur.board.agent === state.board.agent && cur.filesWatchTick === state.filesWatchTick &&
        sameFileOwner(state, cur);
    },
    onReviewFile(target: FilesReviewTarget, returnTo: HTMLElement) {
      const cur = ref.current;
      const anchor = document.getElementById('dock-tab-review');
      if (!anchor || !returnTo.isConnected || returnTo.closest('[inert], [hidden]') ||
          !dockTabOpen(cur.workspaceDock, 'files') || !canUseWorkbenchOverlay() ||
          cur.workspaceBusy || cur.navigating || cur.fileViewerOpen || cur.quickOpenOpen ||
          cur.questions.pending.length || cur.secretRequests.pending.length ||
          cur.board.workspacePath !== target.expectedWorkspace || cur.composerOwner !== state.composerOwner ||
          cur.preferences.activeTabId !== state.preferences.activeTabId || cur.board.agent !== state.board.agent ||
          cur.board.activeSessionId !== state.board.activeSessionId) return;
      const file = { target, anchor, returnTo, sessionId: cur.board.activeSessionId,
        agent: cur.board.agent, tab: cur.preferences.activeTabId, owner: cur.composerOwner };
      // Unlike the Files row, the tab stays connected while Review loads.
      anchor.focus({ preventScroll: true });
      update(s => ({ ...s, reviewFile: file, reviewChange: undefined,
        workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'review') }));
    },
    onOpenFile(path: string) {
      fileViewerReturnFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      void loadFileViewer(path);
    },
    onOpenInEditor: (path: string | null, editorId: string | null) => void handleOpenInEditor(path, editorId),
    onReveal: (path: string | null) => void handleRevealInFiles(path),
  }), [state.board.workspacePath, state.openInEditors, state.board.activeSessionId, state.board.agent,
    state.board.activeSession?.created_at, state.preferences.activeTabId, state.composerOwner, state.filesWatchTick]);
  const onOpenHomeStable = useCallback(() => actionsRef.current.handleOpenHome(), []);
  const onOpenSearchStable = useCallback(() => actionsRef.current.handleOpenSearch(''), []);
  const onRetryOverviewStable = useCallback(() => void actionsRef.current.refreshHomeOverview(true), []);
  const onProjectContextMenuStable = useCallback((anchor: HTMLElement, point?: ContextMenuPoint) => {
    actionsRef.current.openProjectSwitcherContextMenu(anchor, point);
  }, []);
  const onNewSessionStable = useCallback(() => {
    void handleNewSession();
  }, []);
  const onSelectSessionStable = useCallback((sessionId: string) => {
    // T62: rows from another project (All-projects rail / grouped sidebar)
    // open through `open_session_anywhere` without pre-switching the project;
    // rows already in the active workspace keep the lighter `load_session`
    // path (and its T56 hidden-running-view behavior).
    const cur = ref.current;
    const target = resolveSidebarSessionTarget(sessionId, {
      boardSessions: cur.board.sessions,
      activeSessionId: cur.board.activeSessionId,
      overviewSessions: cur.overview?.sessions,
    });
    if (target.inBoard) void handleSelectSession(sessionId);
    else void handleOpenSession(sessionId);
  }, []);
  const onOpenNewThreadDraftStable = useCallback(() => {
    // T71: the New thread draft row reopens the ephemeral draft from any view
    // or session (restoring the saved text + agent/model/access choices).
    void handleOpenNewThreadDraft();
  }, []);
  const onOpenSettingsStable = useCallback(() => {
    handleOpenSettings();
  }, []);
  const onOpenProjectMenuStable = useCallback((anchor: HTMLElement) => {
    openProjectMenu(anchor);
  }, []);
  const onOpenWorktreeMenuStable = useCallback((anchor: HTMLElement) => {
    openWorktreeMenu(anchor);
  }, []);
  const onOpenSessionMenuStable = useCallback(
    (sessionId: string, anchor: HTMLElement, point?: ContextMenuPoint, pinMove?: PinGesture) => {
      // T62: a cross-project row carries its overview DTO + workspace path so
      // the menu header/copy actions name the right project and backend
      // actions (rename/fork/export/delete) open that project first. Local
      // overlay actions (pin/archive/unread/mute/hide) work by id directly.
      const cur = ref.current;
      const target = resolveSidebarSessionTarget(sessionId, {
        boardSessions: cur.board.sessions,
        activeSessionId: cur.board.activeSessionId,
        overviewSessions: cur.overview?.sessions,
      });
      if (target.inBoard || target.session === null) {
        openSessionMenu(sessionId, anchor, point, { pinMove });
        return;
      }
      openSessionMenu(sessionId, anchor, point, {
        session: target.session,
        ...(target.workspacePath !== null ? { workspacePath: target.workspacePath } : {}),
      });
    },
    [],
  );
  const onAttachErrorStable = useCallback((message: string) => {
    pushToast('error', message);
  }, []);
  const onAccessModeStable = useCallback((next: AccessMode) => {
    if (state.composerOwner === ref.current.composerOwner) handleAccessModeChange(next);
  }, [state.composerOwner]);
  const onAgentStable = useCallback((agentId: string) => handleSetAgent(agentId), [state.selectionRevision]);
  const onOpenModelPickerStable = useCallback(() => {
    if (ref.current.selectionRevision === state.selectionRevision) openModelPicker();
  }, [state.selectionRevision]);
  const onCloseTerminalPanelStable = useCallback(closeTerminalPanel, [update]);
  const onHistoryNavigateStable = useCallback((direction: HistoryDirection) => {
    handleHistoryNavigate(direction);
  }, []);
  const onSettingsTabStable = useCallback((tab: SettingsTabId) => {
    update((s) => (s.settingsTab === tab && !s.settingsReveal ? s :
      { ...s, settingsTab: tab, settingsReveal: undefined }));
    // The Secrets panel updates the store independently of the overview.
    if (tab === 'preferences' && !ref.current.websearchProviderPending) {
      void refreshSettingsOverview();
    }
    if (tab === 'worktrees') void refreshWorktrees(true);
  }, [update]);
  const onReasoningEffortStable = useCallback((effort: ReasoningEffort | null) => {
    void handleSelectReasoningEffort(effort);
  }, [displayedEffort, state.selectionRevision]);
  // A click rendered before an owner, input, catalog or selection change
  // cannot run against the replacement draft, even on an A → B → A switch.
  const ownsAction = useCallback(() => {
    const current = ref.current;
    return state.composerOwner === current.composerOwner &&
      state.composerRevision === current.composerRevision &&
      state.selectionRevision === current.selectionRevision &&
      state.composerMenu === current.composerMenu;
  }, [state.composerOwner, state.composerRevision, state.selectionRevision, state.composerMenu]);
  // The callback identity also marks the original draft revision. Revalidate
  // live refs before accepting native events arriving between React commits.
  const ownsPrimaryPrompt = useCallback(() =>
    ownsAction() && state.preferences.activeTabId === ref.current.preferences.activeTabId &&
    primaryComposerAvailable(ref.current) && !sendInFlightRef.current && !mcpPromptBusyRef.current,
  [ownsAction, state.preferences.activeTabId]);
  const historyEntries = promptHistoryRef.current;
  const promptHistory = useMemo(() => ({
    entries: historyEntries,
    current: () => {
      const cur = ref.current;
      return ownsPrimaryPrompt() && promptHistoryRef.current === historyEntries &&
        !cur.shellMode && !cur.draft && !cur.pendingAttachments.length && !cur.quotes.length &&
        cur.historyCursor === null;
    },
  }), [historyEntries, ownsPrimaryPrompt]);
  const onWorkspaceAccess = useCallback(() => {
    if (ownsAction()) openWorkspaceAccess();
  }, [ownsAction, state.workspaceAccess]);
  const onSendStable = useCallback((source?: DirectSubmit) => {
    if (ownsAction()) void handleSend(source);
  }, [ownsAction]);
  const onQueueStable = useCallback((intent?: QueueIntent) => {
    if (ownsAction()) void handleQueueDraft(intent);
  }, [ownsAction]);
  const onSteerStable = useCallback((intent?: 'in-place') => {
    const current = ref.current;
    if (ownsAction() && state.board.steering === current.board.steering &&
        state.preferences.activeTabId === current.preferences.activeTabId) void handleSteerDraft(intent);
  }, [ownsAction, state.board.steering, state.preferences.activeTabId]);
  const onCancelStable = useCallback(() => {
    void handleCancel();
  }, []);
  const onComposerCommandStable = useCallback((command: ComposerCommand) => {
    if (ownsAction()) handleComposerCommand(command);
  }, [ownsAction]);

  // T72: leaving the workbench (Home / Search / Settings) closes the dock when
  // Review is the showing tab, so returning to a session never resurrects a
  // stale Review. Files/Browser keep their previous workbench-scoped state
  // (Browser tabs are still destroyed when leaving the workbench, T45/T64).
  useEffect(() => {
    if (dockTabOpen(state.workspaceDock, 'review') && state.view !== 'workbench') {
      update((s) => {
        const next = closeWorkspaceDockTab(s.workspaceDock, 'review');
        return next === s.workspaceDock ? s : { ...s, workspaceDock: next };
      });
    }
  }, [state.workspaceDock, state.view, update]);

  // T30: an open Review tab refreshes when a running turn finishes (the worktree
  // changed while Review was showing). Undo bumps the same key in handleUndo.
  useEffect(() => {
    const wasBusy = reviewWasBusyRef.current;
    reviewWasBusyRef.current = state.board.busy;
    if (wasBusy && !state.board.busy) {
      update((s) =>
        dockTabOpen(s.workspaceDock, 'review')
          ? { ...s, reviewRefreshKey: s.reviewRefreshKey + 1 }
          : s,
      );
    }
  }, [state.board.busy, update]);

  // T73: tabs are auto-managed. Every route that displays a session (sidebar,
  // Home, Search, palette, new session, fork, import, cross-workspace open,
  // first-send session adoption, delete fallback) lands in `board.activeSessionId`
  // and this effect opens/reuses/touches that session's tab — no manual add.
  // Adopting a session runs the LRU policy with the current pin/running
  // protection (never closing pinned, running or active tabs). A null session
  // (Home / new-thread draft) clears the active tab but keeps the open tabs;
  // T71 lazy drafts never get a tab until the first send creates a session.
  const tabPinnedKey = state.sessionUi.pinned.join('\u0000');
  const tabRunningKey = [...runningSessionIdsForTabs(state.board)].sort().join('\u0000');

  // Keep the selected draft's base and custom effective model distinct.
  // Inherited effort is never persisted as an explicit user preference.
  useEffect(() => {
    if (state.phase !== 'ready' || state.board.activeSessionId !== null ||
        state.pendingSessionId !== null || state.resyncing || state.selection ||
        state.board.workspacePath !== ref.current.board.workspacePath ||
        firstSendRef.current?.workspace === state.board.workspacePath) return;
    const workspace = state.board.workspacePath;
    const existing = draftAt(draftBookRef.current, workspace);
    const current = existing?.choice;
    const modelId = baseModel(state.board);
    const baselineModelId = newThreadBaselineModel(current ?? null, state.newThreadBaselineModelId, modelId);
    const agent = state.board.agent;
    const effort = state.draftEffort;
    const explicit = effort !== undefined || agent !== 'build' || modelId !== baselineModelId;
    if (!explicit && !existing?.text && !existing?.queue?.length) {
      if (current) rememberDraft({ choice: undefined }, workspace);
      return;
    }
    const effectiveModelId = effort === undefined ? undefined : state.board.modelId;
    if (current && current.agent === agent && current.modelId === modelId &&
        current.baselineModelId === baselineModelId && current.effort === effort &&
        current.effectiveModelId === effectiveModelId) return;
    const choice: DraftChoice = { agent, modelId, baselineModelId, effort, effectiveModelId };
    rememberDraft({ choice }, workspace);
  }, [
    state.phase, state.board.activeSessionId, state.board.workspacePath, state.board.agent,
    state.board.modelId, state.board.draftModelId, state.pendingSessionId, state.resyncing,
    state.selection, state.draftEffort, state.newThreadBaselineModelId, state.draft, queues.new,
  ]);

  // T71: prune once on ready. Read live ownership after archive sync, since
  // tabs or queues may have changed while it was pending. A switch to a
  // different project cancels this startup's cleanup.
  useEffect(() => {
    if (state.phase !== 'ready' || state.setupReconfigure || pruneDoneRef.current) return;
    pruneDoneRef.current = true;
    const workspace = state.board.workspacePath;
    void (async () => {
      try {
        if (!(await archiveSync.beforePrune())) return;
        const cur = ref.current;
        if (cur.phase !== 'ready' || cur.setupReconfigure || cur.workspaceBusy ||
            cur.board.workspacePath !== workspace) return;
        const keep = pruneKeepIds(emptyKeepStateFor(cur, draftsRef.current, queuesRef.current));
        const removed = await pruneEmptySessions(keep, workspace);
        if (removed.length === 0) return;
        update((s) => ({
          ...s,
          emptySessionIds: s.emptySessionIds.filter((id) => !removed.includes(id)),
          board:
            s.board.sessions.length === 0
              ? s.board
              : { ...s.board, sessions: withoutRemovedSessions(s.board.sessions, removed) },
          overview:
            s.overview === null
              ? null
              : { ...s.overview, sessions: withoutRemovedSessions(s.overview.sessions, removed) },
        }));
        void refreshProjects(true);
        void refreshHomeOverview(true);
      } catch {
        // Best effort: hiding already keeps legacy empty rows out of the lists.
      }
    })();
  }, [state.phase, state.setupReconfigure]);

  // T72 shared mode still starts closed. Per-chat recall has a separate
  // store and never replaces the last shared tab with a chat's choice.
  useEffect(() => {
    if (!state.preferences.rememberChatPanels) writeWorkspaceDockTab(state.workspaceDock.tab);
  }, [state.workspaceDock.tab, state.preferences.rememberChatPanels]);
  useEffect(() => {
    if (state.preferences.rememberChatPanels) writeChatDocks(state.chatDocks);
  }, [state.chatDocks, state.preferences.rememberChatPanels]);

  // Share only in-flight digests across Home refreshes. Results belong
  // to the current path set and are never persisted alongside paths.
  const pendingWorkspaceIds = useRef(new Map<string, Promise<string | null>>());
  useEffect(() => {
    if (state.phase !== 'ready') return;
    const paths = closedWorkspacePaths(state);
    const ids = state.closedWorkspaceIds;
    if (paths.size === ids.size && [...paths].every((path) => ids.has(path))) return;
    let cancelled = false;
    const pending = pendingWorkspaceIds.current;
    function digest(path: string) {
      const current = pending.get(path);
      if (current) return current;
      const request = closedWorkspaceId(path).finally(() => pending.delete(path));
      pending.set(path, request);
      return request;
    }
    void Promise.all([...paths].map(async (path) =>
      [path, ids.has(path) ? ids.get(path)! : await digest(path)] as const,
    )).then((entries) => {
      if (!cancelled) update((s) => ({ ...s, closedWorkspaceIds: new Map(entries) }));
    });
    return () => { cancelled = true; };
  }, [state.phase, state.closedTabs, state.closedWorkspaceIds, state.closedLookup, state.preferences.openTabs,
    state.preferences.snoozedTabs, state.board.activeSessionId, state.board.activeSession, state.board.sessions,
    state.board.workspacePath, state.overview]);

  useEffect(() => {
    if (state.phase !== 'ready') return;
    let timer: number | undefined;
    function sync() {
      const cur = ref.current;
      const now = Date.now();
      const kept = retainedClosedTabs(cur, now);
      if (kept.length !== cur.closedTabs.length) {
        update((s) => ({ ...s, closedTabs: kept }));
        return;
      }
      saveClosedTabs(cur, now);
      // Keep the full same-launch stack. Age out its disk copies and any
      // restored tabs even if the workbench is left idle for a week.
      const deadlines = kept.map((tab) => (tab.restored?.closedAt ?? tab.closedAt ?? 0) +
        CLOSED_TAB_AGE + 1).filter((at) => at > now);
      if (deadlines.length) timer = window.setTimeout(sync, Math.min(...deadlines) - now);
    }
    sync();
    return () => window.clearTimeout(timer);
  }, [state.phase, state.closedTabs, state.closedWorkspaceIds, state.closedLookup, state.preferences.openTabs,
    state.board.activeSessionId, state.board.activeSession, state.board.sessions, state.board.workspacePath, state.overview,
    state.pendingDelete, state.sessionUi, state.emptySessionIds, state.closedMetadataReady, state.preferences.snoozedTabs]);

  useEffect(() => {
    const sync = (event: StorageEvent) => {
      if (event.key !== null && event.key !== PREFS_STORAGE_KEY) return;
      const before = ref.current.preferences;
      const latest = currentPreferences();
      // A clear, a failed read or an intervening Ask event all revoke the
      // cached grant, even if a later write already put Accept all back.
      const autoAcceptPermissions = before.autoAcceptPermissions &&
        !!latest?.autoAcceptPermissions && storedAutoAccept(event.newValue);
      const changed = latest && (before.snoozeTabs !== latest.snoozeTabs ||
        JSON.stringify(before.snoozedTabs) !== JSON.stringify(latest.snoozedTabs));
      if (!changed && before.autoAcceptPermissions === autoAcceptPermissions) return;
      update((s) => ({ ...s, snoozeDialog: changed ? null : s.snoozeDialog, preferences: {
        ...s.preferences, autoAcceptPermissions,
        ...(changed && { snoozeTabs: latest.snoozeTabs, snoozedTabs: latest.snoozedTabs }),
      } }));
    };
    window.addEventListener('storage', sync);
    return () => window.removeEventListener('storage', sync);
  }, [update]);

  // One deadline while the main window is in the foreground. A background
  // window neither polls nor restores tabs. Recheck on focus and relaunch.
  const snoozeReady = state.preferences.snoozeTabs && state.preferences.snoozedTabs.length > 0 &&
    state.closedMetadataReady && !state.pendingDelete && !state.overviewLoading &&
    !state.tabSectionDialog && !sectionActionBlocked(state);
  useEffect(() => {
    if (!snoozeReady) return;
    let sequence = 0;
    let timer: number | undefined;
    function stop() {
      sequence++;
      window.clearTimeout(timer);
    }
    function check() {
      stop();
      const ticket = sequence;
      const current = () => sequence === ticket && !document.hidden && document.hasFocus();
      if (!current()) return;
      const cur = ref.current;
      const saved = cur.preferences.snoozedTabs;
      const now = Date.now();
      if (saved.some((tab) => !checkedSnoozes.current.has(tab) || tab.wakeAt <= now || !retainSnooze(cur, tab, now))) {
        void returnSnoozedTab(current);
      }
      const deadlines = saved.flatMap((tab) => [tab.wakeAt, tab.closedAt + CLOSED_TAB_AGE + 1])
        .filter((at) => at > now);
      if (deadlines.length) timer = window.setTimeout(check, Math.min(...deadlines) - now);
    }
    check();
    window.addEventListener('focus', check);
    window.addEventListener('blur', stop);
    document.addEventListener('visibilitychange', check);
    return () => {
      stop();
      window.removeEventListener('focus', check);
      window.removeEventListener('blur', stop);
      document.removeEventListener('visibilitychange', check);
    };
  }, [snoozeReady, state.preferences.snoozedTabs, state.preferences.openTabs, state.composerOwner,
    state.sessionUi.hidden, state.sessionUi.archived, state.pendingDelete, state.emptySessionIds,
    state.board.workspacePath, state.board.sessions, state.overview, state.closedWorkspaceIds]);

  const canReopenClosed = useMemo(() => availableClosedTabs(state).length > 0,
    [state.closedTabs, state.closedWorkspaceIds, state.closedLookup, state.preferences.openTabs, state.board.activeSession,
      state.board.activeSessionId, state.board.sessions, state.board.workspacePath, state.overview, state.pendingDelete,
      state.sessionUi, state.emptySessionIds, state.closedMetadataReady, state.preferences.snoozedTabs]);

  // T22: keep persisted tabs/active tab in step with the live backend session.
  // Explicit tab actions set activeTabId first; this effect adds/reuses tabs
  // for every other route (sidebar, Home, Search, new session, fork, delete).
  useEffect(() => {
    if (state.phase !== 'ready' || state.setupReconfigure) return;
    const cur = ref.current;
    // Home / Search / Settings never invent a tab on their own: closing the
    // last tab lands on Home with the thread still loaded (`activeSessionId`
    // unchanged), so only the workbench syncs. Re-entering the workbench via
    // the same session's Home/Search row then opens a fresh tab because `view`
    // is part of the effect's dependencies.
    if (cur.view !== 'workbench') return;
    const prefs = cur.preferences;
    const activeSessionId = cur.board.activeSessionId;
    // A just-settled load can already have a keyboard follow-up in flight.
    // Don't replace that exact optimistic view with the intermediate chat.
    if (cur.pendingSessionId && keyboardTab.current?.load.target.sessionId === cur.pendingSessionId) return;
    // Reopen restores its own record, including the original duplicate tab ID.
    if (cur.navigating || reopeningTabRef.current?.sessionId === activeSessionId) return;
    if (activeSessionId === null) {
      if (prefs.activeTabId !== null) updatePreferences({ activeTabId: null });
      return;
    }
    const next = syncTabsWithSession(
      prefs.openTabs,
      prefs.activeTabId,
      activeSessionId,
      tabAutoOptions(cur),
    );
    if (next.tabs !== prefs.openTabs || next.activeTabId !== prefs.activeTabId) {
      updatePreferences({ openTabs: next.tabs, activeTabId: next.activeTabId });
    }
  }, [
    state.phase,
    state.setupReconfigure,
    state.view,
    state.navigating,
    state.board.activeSessionId,
    tabPinnedKey,
    tabRunningKey,
  ]);

  // Observe the confirmed view after tabs synchronize. Optimistic tab
  // touches, in-flight loads and display refreshes do not create visits.
  useEffect(() => {
    update((s) => {
      if (s.phase !== 'ready' || s.navigating || s.pendingSessionId !== null ||
          s.setupReconfigure || s.resyncing || s.workspaceBusy) return s;
      const { activeSessionId, workspacePath } = s.board;
      const { openTabs, activeTabId } = s.preferences;
      let place: Place;
      if (s.view === 'settings') place = { kind: 'settings', tab: s.settingsTab };
      else if (s.view !== 'workbench') place = { kind: s.view };
      else if (activeSessionId === null) place = { kind: 'draft', workspace: workspacePath };
      else {
        const tab = openTabs.find((t) => t.id === activeTabId && t.sessionId === activeSessionId);
        if (!tab) return s;
        place = { kind: 'session', tabId: tab.id, sessionId: activeSessionId };
      }
      const navigation = pruneNavigation(visit(s.navigation, place), openTabs, workspacePath);
      return s.navigation === navigation ? s : { ...s, navigation };
    });
  }, [
    state.phase, state.view, state.settingsTab, state.board.activeSessionId, state.board.workspacePath,
    state.preferences.activeTabId, state.preferences.openTabs, state.setupReconfigure, state.navigating,
    state.pendingSessionId, state.resyncing, state.workspaceBusy, update,
  ]);

  // T73: archived sessions auto-close their tabs unless the session is the one
  // currently displayed (its thread stays on screen until you navigate away)
  // or a turn is still running in it. These are silent auto-closes: they do not
  // go on the ⇧⌘T reopen stack; the session stays reachable via Search → Show
  // archived / Inbox → Archived, and opening it again re-opens a tab.
  const archivedTabKey = state.sessionUi.archived.join('\u0000');
  useEffect(() => {
    if (state.phase !== 'ready' || state.setupReconfigure) return;
    const cur = ref.current;
    const archivedIds = new Set(cur.sessionUi.archived);
    if (archivedIds.size === 0) return;
    const parents = new Map<string, string | null>();
    for (const session of [...cur.board.sessions, ...(cur.overview?.sessions ?? [])]) {
      const parent = session.parent_id ?? null;
      if (!parents.has(session.id)) parents.set(session.id, parent);
    }
    const running = runningSessionIdsForTabs(cur.board);
    const activeId = cur.board.activeSessionId;
    const isArchivedTree = (sessionId: string): boolean => {
      let id: string | null | undefined = sessionId;
      for (let depth = 0; depth < 32 && typeof id === 'string' && id.length > 0; depth += 1) {
        if (archivedIds.has(id)) return true;
        id = parents.get(id) ?? null;
      }
      return false;
    };
    const prefs = cur.preferences;
    const { tabs: nextTabs, closed } = pruneTabs(
      prefs.openTabs,
      activeId,
      (sessionId) =>
        sessionId !== activeId &&
        !running.has(sessionId) &&
        isArchivedTree(sessionId),
    );
    if (closed.length === 0) return;
    archiveHistory.autoClosed(prefs.openTabs, closed);
    const activeStillOpen = nextTabs.some((tab) => tab.id === prefs.activeTabId);
    updatePreferences({
      openTabs: nextTabs,
      ...(activeStillOpen ? null : { activeTabId: null }),
    });
  }, [
    state.phase,
    state.setupReconfigure,
    state.board.activeSessionId,
    archivedTabKey,
    archiveHistory,
    tabRunningKey,
    state.board.sessions,
    state.overview?.sessions,
  ]);

  // Home is capped, so an open chat in another project can be absent from
  // both lists. Wait for the global empty-session check before pruning stale
  // tabs. A live empty row is positive evidence that its tab still exists.
  useEffect(() => {
    if (state.phase !== 'ready' || state.setupReconfigure || state.overview === null ||
        !state.closedMetadataReady) return;
    const cur = ref.current;
    const known = new Set(cur.emptySessionIds);
    for (const row of cur.backgroundTabs) {
      if (backgroundOwner(cur, row)) known.add(row.id);
    }
    // Keep the route back to locally held work even when neither listing
    // contains the owner. The host still verifies it on navigation.
    for (const id of draftSessionIdsFromDrafts(draftsRef.current)) known.add(id);
    for (const id of queuedSessionIds(queuesRef.current)) known.add(id);
    if (cur.pendingSessionId) known.add(cur.pendingSessionId);
    for (const id of cur.overview?.running_session_ids ?? []) known.add(id);
    for (const session of cur.board.sessions) known.add(session.id);
    for (const session of cur.overview?.sessions ?? []) known.add(session.id);
    if (cur.board.activeSessionId !== null) known.add(cur.board.activeSessionId);
    const running = runningSessionIdsForTabs(cur.board);
    const pinned = new Set(cur.sessionUi.pinned);
    const prefs = cur.preferences;
    const { tabs: nextTabs, closed } = pruneTabs(
      prefs.openTabs,
      cur.board.activeSessionId,
      (sessionId) => !known.has(sessionId) && !pinned.has(sessionId) && !running.has(sessionId),
    );
    if (closed.length === 0) return;
    const activeStillOpen = nextTabs.some((tab) => tab.id === prefs.activeTabId);
    updatePreferences({
      openTabs: nextTabs,
      ...(activeStillOpen ? null : { activeTabId: null }),
    });
  }, [
    state.phase,
    state.setupReconfigure,
    state.overview,
    state.closedMetadataReady,
    state.emptySessionIds,
    state.pendingSessionId,
    state.board.sessions,
    state.board.activeSessionId,
    state.sessionUi.pinned,
    tabRunningKey,
  ]);

  // --- Derived view state --------------------------------------------------
  const board = state.board;
  const composerViewport = useMemo(() => composerScroll.viewport(
    board.workspacePath, board.activeSessionId, board.activeSession?.created_at,
  ), [composerScroll, board.workspacePath, board.activeSessionId, board.activeSession?.created_at]);
  const goalView = useGoalStatus({
    target: state.view === 'workbench' && !state.shellMode && !state.pendingSessionId ? asideTarget(board) : null,
    owner: JSON.stringify([state.composerOwner, state.preferences.activeTabId]),
    busy: board.busy, revision: state.goalRevision,
  });
  const goalIndicator = useMemo(() => goalView?.goal ? (
    <GoalIndicator view={goalView} onOpen={(anchor) => { if (ownsAction()) showGoal(anchor); }} />
  ) : null, [goalView, ownsAction]);
  const goalEntry = state.goalSession;
  const openFiles = useMemo(() => filesForBoard(state.fileTabs, board),
    [state.fileTabs, board.workspacePath, board.activeSessionId, board.activeSession, board.sessions]);
  const recentFiles = useMemo(() => recentFileMatches(openFiles), [openFiles]);
  const filePositionKey = JSON.stringify([openFiles.workspace, openFiles.root, state.fileViewerPath]);
  const sourceOwner = useMemo(() => ({
    workspace: board.workspacePath, session: board.activeSessionId, path: state.fileViewerPath,
  }), [board.workspacePath, board.activeSessionId, state.fileViewerPath]);
  const fileComments = useMemo(() => commentsForSource(state.sourceComments, sourceOwner),
    [state.sourceComments, sourceOwner]);

  function currentFileLink() {
    const cur = ref.current;
    return fileLinkAvailable(cur) && !cur.fileViewerLoading && !!cur.fileViewerFile &&
      cur.fileViewerHeading === state.fileViewerHeading &&
      cur.fileViewerFile === state.fileViewerFile && cur.fileViewerPath === state.fileViewerPath &&
      cur.fileViewerWatch.seq === state.fileViewerWatch.seq && sameFileOwner(cur, state) &&
      filesForBoard(cur.fileTabs, cur.board) === openFiles && openFiles.active === cur.fileViewerPath;
  }

  async function openPreviewLink(url: string, current: () => boolean) {
    const target = terminalBrowserDestination(url);
    const available = () => {
      const cur = ref.current;
      return current() && currentFileLink() &&
        cur.board.activeSessionId === (cur.board.activeSession?.id ?? null) &&
        !cur.permissionPending && !cur.board.permissions.length && !cur.questions.pending.length &&
        !cur.secretRequests.pending.length && !getContextMenuRequest() && !document.querySelector('[data-source-editor]');
    };
    if (!target || url !== target.url || !available()) return false;
    await openPreviewBrowserLink(target.url, board.workspacePath, terminalChat(board.activeSession));
    if (!available()) return false;
    const anchor = fileViewerReturnFocusRef.current;
    closeFileViewer(false);
    if (ref.current.fileViewerOpen) return false;
    if (dockTabOpen(ref.current.workspaceDock, 'browser')) restoreShellFocus(anchor);
    else openBrowser(anchor);
    return true;
  }

  function currentFileContext() {
    const cur = ref.current;
    return cur.fileViewerOpen && !cur.quickOpenOpen && !cur.fileViewerLoading && !!cur.fileViewerFile &&
      cur.fileViewerFile === state.fileViewerFile && cur.fileViewerPath === state.fileViewerPath &&
      cur.fileViewerWatch.seq === state.fileViewerWatch.seq && cur.composerOwner === state.composerOwner &&
      sameComposerOrigin(state.board, cur.board) && cur.view === 'workbench' && !cur.shellMode &&
      !settingsActionLocked(cur) && workerParentId(cur.board) === null &&
      !(cur.board.activeSessionId && cur.pendingDelete?.hiddenIds.includes(cur.board.activeSessionId));
  }

  function changeFileComments(items: readonly SourceComment[], id: string, ready: () => boolean) {
    const current = () => currentFileContext() && sameFileOwner(state, ref.current) &&
      ref.current.sourceComments === state.sourceComments && ready();
    if (!current()) {
      return 'The file or chat changed. Review the selection again.';
    }
    const sourceComments = replaceSourceComments(state.sourceComments, sourceOwner, items);
    if (typeof sourceComments === 'string') return sourceComments;
    if (sourceOwner.session !== null) return sourceStore.save(sourceComments, current, id);
    update((s) => ({ ...s, sourceComments }));
    return null;
  }
  // Share the displayed parent across controls while the session snapshot
  // is stable. Action handlers still resolve it against their live board.
  const workerParent = useMemo(() => workerParentId(board),
    [board.workspacePath, board.activeSessionId, board.activeSession, board.sessions]);
  const primaryAvailable = primaryComposerAvailable(state, workerParent);
  const planSession = board.activeSessionId;
  const planCreated = board.activeSession?.created_at;
  const planWorkspace = board.workspacePath;
  const planOwner = state.composerOwner;
  const planTab = state.preferences.activeTabId;
  const planRows = board.todos;
  const planSummary = workerParent === null && !!planSession && board.activeSession?.id === planSession &&
    runningSessionIdFor(board) === planSession && !state.pendingSessionId && !state.workspaceBusy &&
    !state.navigating && state.view === 'workbench' && !state.shellMode ? board.todoInfo : undefined;
  const planDisabled = !!planSummary?.current && (!!workingPlanBlocked(state) || state.paletteOpen);
  const todoIndicator = useMemo(() => {
    if (!planSummary?.current) return null;
    return <TodoIndicator summary={planSummary} todos={planRows} disabled={planDisabled} onOpen={(anchor) => {
      const cur = ref.current;
      if (planDisabled || cur.composerOwner !== planOwner || cur.preferences.activeTabId !== planTab ||
          cur.board.activeSessionId !== planSession || cur.board.activeSession?.created_at !== planCreated ||
          cur.board.workspacePath !== planWorkspace || cur.board.todoInfo !== planSummary ||
          runningSessionIdFor(cur.board) !== planSession || workerParentId(cur.board) !== null) return;
      showWorkingPlan(anchor, 'current');
    }} />;
  }, [planSummary, planRows, planDisabled, planOwner, planTab, planSession, planCreated, planWorkspace]);
  const family = useMemo(() => workerFamilyFor(state), [
    board.workspacePath, board.activeSessionId, board.activeSession, board.sessions, board.runningSessionIds,
    board.runningSessionId, board.busy, state.sessionUi, state.pendingDelete,
  ]);
  const activeWorkers = showWorkerActivity(state)
    ? displayedWorkerOwner(board, state.composerOwner, state.preferences.activeTabId, workerParent) : null;
  const workersUnavailable = !activeWorkers || workerReviewBlocked(state);
  const workerBlocked = family.rows.length ? workerNavigationBlocked(state) : undefined;
  const onEnableEditing = useCallback(() => {
    void handleEnableEditing(board.activeSessionId, board.workspacePath);
  }, [board.activeSessionId, board.workspacePath]);
  // T23: queued follow-ups for the active session (the `new` bucket before any
  // session exists). The strip renders only while non-empty.
  const activeQueue = queueForSession(queues, board.activeSessionId);
  const queueLocked = queueControlsLocked(state);
  const queueOwner = state.composerOwner;
  const queueTab = state.preferences.activeTabId;
  const queueSession = board.activeSessionId;
  const queueTargetTurn = activeQueue.length && !state.shellMode ? activeSteer(board) : null;
  const queueEntry = queueSession ? queueSteers.get(queueSession) : undefined;
  const queueReview = queueEntry && sameQueueTarget(queueEntry.item.target, displayedQueueTarget(board))
    ? queueEntry : undefined;
  const queueTitle = queueTargetTurn && board.activeSession ? sessionTitle(board.activeSession) : '';
  const queueActions = useMemo(() => {
    if (!activeQueue.length) return null;
    // An item ID is only unique in its own immutable bucket. Check that
    // the user still sees the same queue, including after A → B → A,
    // auto-drain, reorder and the handoff from a draft to a saved chat.
    const current = () => {
      const cur = ref.current;
      return cur.composerOwner === queueOwner && cur.preferences.activeTabId === queueTab &&
        cur.board.activeSessionId === queueSession && !queueControlsLocked(cur) &&
        (!queueSession || !queueSteersRef.current.has(queueSession)) &&
        workerParentId(cur.board) === null && queueForSession(queuesRef.current, queueSession) === activeQueue;
    };
    return {
      steer: queueTargetTurn || queueReview ? {
        target: queueTargetTurn,
        review: queueReview,
        open(item: QueuedPrompt) {
          if (current() && queueTargetTurn) reviewQueueSteer({
            item, items: activeQueue, target: queueTargetTurn, title: queueTitle, owner: queueOwner,
            tab: queueTab, held: heldQueuesRef.current.has(queueStorageKey(queueSession)),
          });
        },
        confirm() { if (queueReview) void confirmQueueSteer(queueReview); },
        cancel() { if (queueReview && !queueReview.delivery) finishQueueSteer(queueReview, 'cancel'); },
      } : undefined,
      onRemove(id: string) { if (current()) handleRemoveQueued(id); },
      onMove(id: string, direction: QueueDirection) { if (current()) handleMoveQueued(id, direction); },
      onEdit(id: string, text: string) {
        return current() ? handleEditQueued(id, text) : 'This queue changed. Review the prompt again.';
      },
      onClear() { if (current()) handleClearQueued(); },
      onSendNext() { if (current()) handleSendNext(); },
    };
  }, [activeQueue, queueOwner, queueTab, queueSession, queueTargetTurn, queueReview, queueTitle]);
  // T36: a rewind is refused while a turn is running or cancelling, while a
  // permission prompt is pending, during a resync/session switch or fork.
  // T78: rewind restores files in the DISPLAYED workspace, so it is also
  // blocked while any running turn shares that workspace — other workspaces'
  // turns keep running and do not block it. Unknown running ids are treated
  // conservatively as same-workspace (the host is authoritative).
  const runningSessionIds = runningSessionIdsOf(board);
  const hasRunning = runningSessionIds.length > 0;
  // Index only the immutable local list. Running ownership and the mutable
  // hidden-workspace map must be rechecked on every render.
  const boardSessionIds = useMemo(() => hasRunning ? new Set(board.sessions.map((row) => row.id)) : null,
    [hasRunning, board.sessions]);
  const sameWorkspaceRunningIds = boardSessionIds ? sameWorkspaceRunningIdsFor({
    runningSessionIds,
    workspacePath: board.workspacePath,
    boardSessionIds,
    activeSessionId: board.activeSessionId,
    overviewSessions: state.overview?.sessions,
    hidden: hiddenRunningRef.current,
  }) : NO_SESSION_IDS;
  const rewindBlockedNow =
    board.busy ||
    board.cancelling ||
    sameWorkspaceRunningIds.length > 0 ||
    state.resyncing ||
    state.pendingSessionId !== null ||
    state.forkingMessageId !== null ||
    currentPermission(board.permissions) !== null;
  const rewindBlockedMessage =
    board.busy || board.cancelling
      ? REWIND_BUSY_MESSAGE
      : sameWorkspaceRunningIds.length > 0
        ? REWIND_WORKSPACE_BUSY_MESSAGE
        : REWIND_BUSY_MESSAGE;
  // T31: the target tree stays optimistically hidden from every list while its
  // 8 s Undo window is open (never persisted: a reload shows the thread again).
  const pendingDeletedIds = state.pendingDelete?.hiddenIds ?? NO_SESSION_IDS;
  const relatedChats = useMemo(() => forkLinks(board, pendingDeletedIds),
    [board.workspacePath, board.activeSessionId, board.activeSession, board.sessions, pendingDeletedIds]);
  const forkOrigin = relatedChats && (
    <ForkOrigin key={relatedChats.fromSessionId} links={relatedChats} blocked={forkNavigationBlocked(state)}
      onOpen={(id) => void handleSelectSession(id, { fork: relatedChats })} />
  );
  // T71: abandoned-empty-session hiding. Candidate ids come from the host
  // (`list_empty_sessions`); active, running, open, queued and draft-bearing
  // ids stay visible. `sidebarHiddenIds` merges them into the existing
  // T20/T31 hidden overlay the Sidebar/Inbox already filter on.
  // Draft changes can add or remove a keep exemption. Preserve the previous
  // array only when every resulting hidden ID is unchanged and in order.
  const previousHidden = useRef(NO_SESSION_IDS);
  const hiddenEmptyIds = useMemo(
    () => {
      if (!state.emptySessionIds.length) return NO_SESSION_IDS;
      const hidden = hiddenEmptySessionIds(state.emptySessionIds, emptyKeepStateFor(state, draftsRef.current, queues));
      if (!hidden.length) return NO_SESSION_IDS;
      const last = previousHidden.current;
      return hidden.length === last.length && hidden.every((id, index) => last[index] === id) ? last : hidden;
    },
    [
      state.emptySessionIds,
      state.board.activeSessionId,
      state.board.runningSessionId,
      state.board.runningSessionIds,
      state.board.busy,
      state.overview?.running_session_ids,
      state.pendingSessionId,
      state.preferences.openTabs,
      state.sessionUi,
      queues,
      draftsRevision,
    ],
  );
  useLayoutEffect(() => { previousHidden.current = hiddenEmptyIds; }, [hiddenEmptyIds]);
  const sidebarHiddenIds = useMemo(
    () => [...state.sessionUi.hidden, ...hiddenEmptyIds],
    [state.sessionUi.hidden, hiddenEmptyIds],
  );
  const searchOverlay = useMemo(() => ({
    pinnedIds: searchPreferenceIds(state.sessionUi.pinned),
    archivedIds: searchPreferenceIds(state.sessionUi.archived),
    hiddenIds: searchPreferenceIds(state.sessionUi.hidden),
  }), [state.sessionUi.pinned, state.sessionUi.archived, state.sessionUi.hidden]);
  const visibleOverview = useMemo(
    () =>
      state.overview === null
        ? null
        : {
            ...state.overview,
            sessions: filterHiddenEmptySessions(state.overview.sessions, hiddenEmptyIds),
          },
    [state.overview, hiddenEmptyIds],
  );
  // T71: the started ephemeral new-thread draft row (rail + Inbox). While on
  // the draft it is computed live from the composer (text, staged attachments/quotes,
  // non-default agent/model/access); while away, the saved `new` draft text and
  // the persisted intent record keep the row visible so the draft can be resumed.
  const fallbackAutoAccept = workspaceFallback(
    state.workspaceAccess, board.workspacePath, state.preferences.autoAcceptPermissions,
  );
  // An open chat edits its own draft. A parked new-thread row depends on
  // the saved text for the displayed workspace, never that chat's input.
  const newThreadText = board.activeSessionId === null && !isPrivateCommand(state.draft)
    ? state.draft : draftsRef.current.new ?? '';
  const newThreadDraftRow = useMemo(() => {
    const active = board.activeSessionId === null;
    const defaultAccess = defaultAccessMode(fallbackAutoAccept);
    const access = effectiveAccessMode(state.accessModes, null, fallbackAutoAccept);
    const baseline = newThreadBaselineModel(
      newThreadMeta,
      state.newThreadBaselineModelId,
      baseModel(board),
    );
    const input: NewThreadDraftInput = {
      text: newThreadText,
      imageCount: state.pendingAttachments.length,
      quoteCount: state.quotes.length,
      agent: board.agent,
      modelId: baseModel(board),
      accessMode: access,
      baselineModelId: baseline,
      defaultAccessMode: defaultAccess,
    };
    const savedAccessChanged =
      state.accessModes[NEW_CHAT_ACCESS_KEY] !== undefined && access !== defaultAccess;
    const effort = active ? state.draftEffort : newThreadMeta?.effort;
    const queued = queues.new?.length ?? 0;
    const started = queued > 0 || effort !== undefined || (active
      ? isNewThreadStarted(input)
      : newThreadText.trim().length > 0 || newThreadMeta !== null || savedAccessChanged);
    if (!started) return null;
    const flags: string[] = [];
    if (active) {
      flags.push(
        ...newThreadChoiceFlags(input, {
          agent: `Agent: ${agentDisplayName(board.agent)}`,
          model: `Model: ${modelDisplayName(baseModel(board))}`,
          access: accessModeLabel(access),
        }),
      );
    } else if (newThreadMeta !== null) {
      if (newThreadMeta.agent !== 'build') {
        flags.push(`Agent: ${agentDisplayName(newThreadMeta.agent)}`);
      }
      if (
        newThreadMeta.modelId.length > 0 &&
        newThreadMeta.modelId !== newThreadMeta.baselineModelId
      ) {
        flags.push(`Model: ${modelDisplayName(newThreadMeta.modelId)}`);
      }
    }
    if (!active && savedAccessChanged) flags.push(accessModeLabel(access));
    if (queued) flags.push(`${queued} queued`);
    if (effort !== undefined) flags.push(`Effort: ${effort}`);
    return {
      text: newThreadText,
      imageCount: active ? state.pendingAttachments.length : 0,
      quoteCount: active ? state.quotes.length : 0,
      flags: [...new Set(flags)],
      active: active && state.view === 'workbench',
      projectName: workspaceBasename(board.workspacePath),
    };
  }, [
    queues.new,
    state.draftEffort,
    board.activeSessionId,
    board.agent,
    board.modelId,
    board.draftModelId,
    board.workspacePath,
    newThreadText,
    state.pendingAttachments.length,
    state.quotes.length,
    state.view,
    state.accessModes,
    fallbackAutoAccept,
    state.newThreadBaselineModelId,
    newThreadMeta,
  ]);
  // Sidebar-visible sessions (T20 + T31): archived/hidden threads (and children
  // of archived/hidden parents) are hidden, except the active one which stays
  // visible until the user switches away; pending-deleted threads are never
  // kept. Pinned threads sort first in the rail navigation too.
  // T71: abandoned empty sessions are filtered out unless held (active,
  // running, pinned, drafted, overlay-held) — see `hiddenEmptyIds`.
  const visibleSessions = useMemo(
    () => filterHiddenEmptySessions(
      filterVisibleSessions(board.sessions, state.sessionUi, board.activeSessionId, pendingDeletedIds),
      hiddenEmptyIds,
    ),
    [board.sessions, state.sessionUi, board.activeSessionId, pendingDeletedIds, hiddenEmptyIds],
  );
  // T62: hybrid project/session scope. `auto` shows All projects when more than
  // one project is known (a single project keeps the familiar flat list); an
  // explicit menu choice pins all/current. The rail groups rows from the same
  // overview data Home uses, plus the active workspace's full board list.
  const sidebarProjects = useMemo(
    () =>
      collectSidebarProjects(state.projects, state.overview?.projects ?? [], board.workspacePath),
    [state.projects, state.overview?.projects, board.workspacePath],
  );
  const paletteProjects = useMemo(() => namedProjects(sidebarProjects, state.projectNames),
    [sidebarProjects, state.projectNames]);
  const sessionScope = effectiveSidebarScope(state.sessionScopeMode, sidebarProjects.length);
  // T66: Inbox inputs shared with the sidebar, palette and unseen shortcuts.
  // Waiting signals are memoized by their source arrays so the memoized
  // Sidebar does not re-render on unrelated streaming updates.
  const inboxWaitingSignals = useMemo(
    () => inboxWaitingSignalsFor(state),
    [
      state.board.permissions,
      state.board.sessions,
      state.questions.pending,
      state.secretRequests.pending,
      state.board.busy,
      state.board.runningSessionIds,
      state.board.runningSessionId,
      state.board.activeSessionId,
    ],
  );
  const closedHistory = state.paletteOpen && state.paletteMode === 'closed' ? closedSearchFor(state) : null;
  const paletteInventory = useMemo<PaletteInventory | undefined>(() => {
    if (!state.paletteOpen || (state.paletteMode !== 'quick' && state.paletteMode !== 'projects' &&
        state.paletteMode !== 'all')) return;
    return {
      board: { workspacePath: board.workspacePath, sessions: board.sessions, activeSession: board.activeSession },
      source: state.overview ?? undefined, loading: state.overviewLoading, error: !!state.overviewError,
      hidden: sidebarHiddenIds, archived: state.sessionUi.archived, pending: pendingDeletedIds,
    };
  }, [state.paletteOpen, state.paletteMode, board.workspacePath, board.sessions, board.activeSession,
    state.overview, state.overviewLoading, state.overviewError, sidebarHiddenIds, state.sessionUi.archived, pendingDeletedIds]);
  // Include local threads outside the bounded cross-project overview.
  // Archive search intentionally excludes hidden and pending-delete rows.
  const paletteSessions = useMemo(() => {
    if (!state.paletteOpen || state.paletteMode === 'commands' || state.paletteMode === 'projects' ||
        state.paletteMode === 'closed' || state.paletteMode === 'workers') {
      return { visible: NO_SESSIONS, archived: NO_SESSIONS };
    }
    const all = new Map((state.overview?.sessions ?? NO_SESSIONS).map((row) => [row.id, row]));
    for (const row of board.sessions) {
      if (row.parent_id === null) all.set(row.id, { ...row, workspace_path: board.workspacePath });
    }
    const rows = filterHiddenEmptySessions([...all.values()], hiddenEmptyIds);
    return {
      visible: excludeSessionOverlay(rows, state.sessionUi, pendingDeletedIds),
      archived: rows.filter((row) => isSessionArchived(state.sessionUi, row.id) &&
        !isSessionHidden(state.sessionUi, row.id) && !pendingDeletedIds.includes(row.id)),
    };
  }, [state.paletteOpen, state.paletteMode, state.overview?.sessions, state.sessionUi, board.sessions,
    board.workspacePath, pendingDeletedIds, hiddenEmptyIds]);
  const fileNavigation = useMemo<FileNavigation>(() => {
    const origin = { workspacePath: board.workspacePath, activeSessionId: board.activeSessionId };
    const owner = state.composerOwner;
    const tab = state.preferences.activeTabId;
    const created = board.activeSession?.created_at;
    return {
      workspace: origin.workspacePath,
      sessionId: origin.activeSessionId,
      open(target, anchor, tool) {
        const available = () => {
          const cur = ref.current;
          return anchor.isConnected && !anchor.closest('[inert]') &&
            sameComposerOrigin(origin, cur.board) && canUseWorkbenchOverlay() &&
            !cur.workspaceBusy && !cur.navigating && !cur.fileViewerOpen && !cur.quickOpenOpen &&
            !cur.questions.pending.length && !cur.secretRequests.pending.length;
        };
        if (!available()) return;
        if (tool) {
          if (target.kind !== 'file') return;
          const source = ref.current;
          const currentTool = () => {
            const cur = ref.current;
            if (!available() || !origin.activeSessionId || cur.board.activeSession?.id !== origin.activeSessionId ||
                created === undefined || cur.board.activeSession.created_at !== created ||
                cur.composerOwner !== owner || cur.preferences.activeTabId !== tab ||
                !sameFileOwner(source, cur) || selectionTransition(cur) || !workbenchInputAvailable(cur) ||
                getContextMenuRequest() || anchor.closest('[hidden]')) return false;
            // A replacement can reuse a call id. Match the exact displayed
            // object and refuse another copy with the same message identity.
            let found = false;
            for (const turn of cur.board.turns) {
              for (const row of turn.tools) {
                if (row.callId !== tool.callId || row.messageId !== tool.messageId) continue;
                if (found || row !== tool) return false;
                found = true;
              }
            }
            return found;
          };
          if (!currentTool() || !matchesTimelineFile(tool, origin.workspacePath, target)) return;
          void openBoundSource(origin.workspacePath, target, anchor, currentTool);
          return;
        }
        if (target.kind === 'change') {
          const cur = ref.current;
          const sessionId = origin.activeSessionId;
          if (!sessionId || cur.composerOwner !== owner || cur.preferences.activeTabId !== tab) return;
          if (document.querySelector('[data-review-comment-input], [data-review-comment-confirm]')) {
            pushToast('info', 'Save or cancel the comment first');
            return;
          }
          anchor.focus({ preventScroll: true });
          rememberPanel('dock', anchor);
          update((s) => ({
            ...s,
            workspaceDock: openWorkspaceDockTab(s.workspaceDock, 'review'),
            reviewChange: { sessionId, workspace: origin.workspacePath, target, tab, owner, anchor },
            sessionMenu: null,
            projectMenuAnchor: null,
          }));
          return;
        }
        if (target.kind === 'external') {
          void openExternalUrl(target.url).catch(() => {
            if (!available()) return;
            const message = 'Could not open this external link.';
            const destination = normalizeBrowserUrl(target.url);
            if (!destination.ok || !destination.url.startsWith('https://')) {
              pushToast('warning', message);
              return;
            }
            // Keep the shell scope unchanged. Visiting an untrusted site
            // inside the browser dock requires a second, explicit action.
            const host = new URL(destination.url).host;
            const id = pushToast('warning', message + ' ' + host, {
              duration: 10000,
              action: {
                label: 'View in Browser',
                ariaLabel: 'Open ' + host + ' in a new Browser tab',
                onClick: () => {
                  dismissToast(id);
                  if (!available()) return;
                  void openBrowserTab(destination.url).then(() => {
                    if (available()) openBrowser(anchor);
                  }).catch(() => {
                    if (available()) pushToast('warning', 'Could not open a Browser tab.');
                  });
                },
              },
            });
          });
          return;
        }
        fileViewerReturnFocusRef.current = anchor;
        void loadFileViewer(target.path, target.line, undefined, target);
      },
    };
  }, [board.activeSessionId, board.activeSession?.created_at, board.workspacePath, state.composerOwner, state.preferences.activeTabId]);
  // Only build a directory if the user opens @ or renders a real chip.
  // Keep the rendered owner while reading live navigation guards on click.
  const sessionLinkIndex = useMemo(() => sessionMentionDirectory({
    workspacePath: board.workspacePath, sessions: board.sessions, activeSession: board.activeSession,
  }, state.overview, board.activeSessionId, sidebarHiddenIds, state.sessionUi.archived, pendingDeletedIds),
  [board.workspacePath, board.sessions, board.activeSession, state.overview, board.activeSessionId,
    sidebarHiddenIds, state.sessionUi.archived, pendingDeletedIds]);
  const handleOpenSessionLink = useCallback((id: string) => {
    actionsRef.current.openSessionLink(id, sessionLinkIndex.owner(id), state.composerOwner);
  }, [sessionLinkIndex, state.composerOwner]);
  const handleSessionChipMenu = useCallback((chip: SessionChipMenu) => {
    actionsRef.current.openSessionChipMenu(chip, sessionLinkIndex, state.composerOwner, state.preferences.activeTabId);
  }, [sessionLinkIndex, state.composerOwner, state.preferences.activeTabId]);
  const turns = board.turns;
  const transcriptDetail = useMemo(() => timelineDetail(state.preferences), [state.preferences]);
  const previewTurn = !board.busy && !workerParent && !state.workspaceBusy &&
    state.settingsOverview?.mcp_app_views !== false && !state.settingsOverview?.mcp_app_views_blocked
    ? turns.at(-1) : undefined;
  const appViews = useMcpAppViews(board.workspacePath, board.activeSessionId, previewTurn);
  const telemetry = useMemo(() => totalUsage(turns), [turns]);
  const diagnosticsCount = useMemo(() => countDiagnostics(board.diagnostics), [board.diagnostics]);
  const permissionRequest = currentPermission(board.permissions);
  const localShellRequest = state.shellMode && permissionRequest?.action === 'shell' &&
    permissionRequest.session_id === board.activeSessionId;
  const permissionId = permissionRequest?.id ?? null;
  // T60: access mode for the displayed chat (root session; the new-thread
  // bucket when no session exists yet) and for the permission modal's chat.
  const activeAccessRootId = useMemo(
    () => board.activeSessionId === null ? null : rootSessionIdFor(board.sessions, board.activeSessionId),
    [board.workspacePath, board.sessions, board.activeSessionId],
  );
  const activeAccessMode = effectiveAccessMode(
    state.accessModes,
    activeAccessRootId,
    fallbackAutoAccept,
  );
  const permissionRoot = permissionRequest ? permissionOwner(board, permissionRequest.session_id) : null;
  const permissionAccessMode = permissionRequest ? requestAccessMode(state, permissionRequest, permissionRoot) : 'ask';
  const activeQuestion = state.displayedQuestion;
  const questionForm = activeQuestion && questionDrafts.get(activeQuestion);
  // T111: the modal shows the oldest pending secret request; later ones
  // surface as soon as it is saved/skipped (host FIFO order, T70 by id).
  const secretReview = state.secretReview;
  const activeSecretRequest = secretReview?.request ?? null;
  const toolSelected = selectedTool(board);
  const activeTitle =
    board.activeSession === null ||
    (board.activeSession.title.trim().length === 0 && board.turns.length === 0)
      ? 'New thread'
      : sessionTitle(board.activeSession);
  // T70: multiple turns may run at once across sessions/workspaces/models.
  // `runningSessionIds` drives every per-session indicator; `runningSessionId`
  // stays as the legacy displayed/first id for older call sites.
  const runningSessionId = runningSessionIdFor(board);
  // T78: only sessions still reported running keep a "Stopping…" marker.
  const stoppingSessionIds = useMemo(
    () => reconcileStoppingSessions(state.stoppingSessionIds, runningSessionIds),
    [state.stoppingSessionIds, runningSessionIds],
  );
  // T73: resolved tab views for the compact Side tab strip and the Top tabs
  // strip. T56/T64/T70: any running session's tab shows the busy spinner even
  // when hidden; pinned sessions carry a pin mark; hidden finishes stay unread.
  const runningTabIds = runningSessionIdsForTabs(state.board);
  const tabDetailsFor = useMemo(
    () => indexSessionTabs(board.workspacePath, board.sessions, state.backgroundTabs.length
      ? [...(state.overview?.sessions ?? []), ...state.backgroundTabs] : state.overview?.sessions),
    [board.workspacePath, board.sessions, state.overview?.sessions, state.backgroundTabs],
  );
  const tabOwners = useMemo(() => sectionOwnersFor(state), [
    board.workspacePath, board.sessions, board.activeSession, state.overview?.sessions, state.sessionUi.pinned,
    state.backgroundTabs,
    state.pendingDelete,
  ]);
  const sectionsBlocked = !!sectionActionBlocked(state) || !!state.tabSectionDialog;
  useEffect(() => {
    const receive = (event: StorageEvent) => {
      if (event.key === null || event.key === SESSION_STATE_STORAGE_KEY) {
        homeReadRevision.current++;
        syncPinLayout();
      }
    };
    window.addEventListener('storage', receive);
    return () => window.removeEventListener('storage', receive);
  }, [update]);
  // Physical Ctrl+G remains Stop during a turn. Cmd+G is distinct on macOS.
  const groupKey = (IS_MAC_PLATFORM || !board.busy) && !state.findOpen;
  const tabSectionControls = useMemo<TabSectionControls>(() => ({
    sections: state.tabSections,
    selection: state.tabSelection,
    owners: tabOwners,
    isMac: IS_MAC_PLATFORM,
    blocked: sectionsBlocked,
    groupKey,
    select: (target, surface, order, range) => {
      const cur = ref.current;
      if (cur.tabSectionDialog || sectionActionBlocked(cur) ||
          sectionOwnersFor(cur).get(target.sessionId)?.workspace !== target.workspace) return;
      const next = selectForSection(cur.tabSelection, target, surface, order, cur.board.activeSessionId, range);
      update((s) => ({ ...s, tabSelection: next }));
    },
    clear: clearTabSelection,
    organize: (selection, anchor) => {
      if (selection === ref.current.tabSelection) organizeTabs(selection, anchor);
    },
    toggle: (section, surface) => changeSection(section, { kind: 'fold', section: section.id, surface }),
    menu: showTabSectionMenu,
  }), [state.tabSections, state.tabSelection, tabOwners, sectionsBlocked, groupKey, update]);

  // Keep close-neighbor and reopen order consistent with the visible strip,
  // including when a restored tab's owner arrives in a later overview.
  useEffect(() => {
    const cur = ref.current;
    if (cur.phase !== 'ready' || cur.tabSections !== state.tabSections || !cur.tabSections.length) return;
    const tabs = cur.preferences.openTabs;
    const ordered = orderedSectionTabs(tabs, cur.tabSections, tabOwners);
    if (ordered !== tabs) updatePreferences({ openTabs: ordered });
  }, [tabOwners, state.tabSections, state.phase, state.preferences.openTabs]);
  useEffect(() => {
    const listen = (e: StorageEvent) => {
      if (e.key !== TAB_SECTIONS_KEY && e.key !== null) return;
      receiveSections(loadTabSections());
    };
    window.addEventListener('storage', listen);
    return () => window.removeEventListener('storage', listen);
  }, [update]);

  // As in Inbox, approval wins over an input request. Keep the underlying
  // running flag for Stop, folded sections and tab lifetime protection.
  const waitingOwners = useRef<WaitingOwners | undefined>(undefined);
  const waitingByTab = useMemo(
    () => inboxWaitingSignals.length
      ? waitingTabs(state, waitingSourcesFor(state), runningSessionIdsForTabs(board),
        (id) => permissionScope(board, id), waitingOwners.current) : undefined,
    [inboxWaitingSignals, board.activeSession, board.workspacePath, state.overview,
      state.pendingDelete, state.sessionUi, state.preferences.openTabs],
  );
  useLayoutEffect(() => { waitingOwners.current = waitingByTab?.owners; }, [waitingByTab]);
  const pinControls = useMemo<PinControls | undefined>(() => {
    if (!state.sessionUi.pinned.length || state.preferences.interfaceLayout !== 'side') return;
    return {
      workspace: normalizeProjectPath(board.workspacePath), folders: state.sessionUi.pinFolders ?? [],
      waiting: waitingByTab?.waiting, failures: state.tabFailures,
      order: state.sessionUi.pinOrder ?? [], owner: state.composerOwner,
      revision: pinRevision.current, move: commitPinMove,
      owners: projectPinOwners(state), blocked: sectionsBlocked || !!state.tabSelection,
      toggle: (folder) => changePins({ kind: 'collapse', folder }),
      menu: pinFolderMenu,
    };
  }, [state.sessionUi, state.composerOwner, state.preferences.interfaceLayout, board.workspacePath, board.activeSession, board.sessions,
    state.overview?.sessions, state.pendingDelete, sectionsBlocked, state.tabSelection, waitingByTab, state.tabFailures]);
  const railMarks = useMemo(() => {
    if (state.preferences.interfaceLayout !== 'side' || state.preferences.sidebarVisible ||
        state.phase !== 'ready' || state.setupReconfigure || !state.sessionUi.unread.length) return;
    return sidebarUnreadMarks(state);
  }, [state.preferences.interfaceLayout, state.preferences.sidebarVisible, state.preferences.openTabs,
    state.phase, state.setupReconfigure, state.sessionUi, state.tabFailures, state.backgroundTabs,
    state.pendingDelete, state.overview, board.workspacePath, board.sessions, board.activeSession]);
  const tabViews: SessionPreviewTab[] = state.preferences.openTabs.map((tab) => {
    const active = tab.id === state.preferences.activeTabId;
    const muted = state.sessionUi.muted.includes(tab.sessionId);
    return {
      id: tab.id,
      sessionId: tab.sessionId,
      ...tabDetailsFor(tab.sessionId, board.activeSession),
      active,
      waiting: waitingByTab?.waiting.get(tab.sessionId),
      failed: !muted && state.tabFailures.some((entry) => entry.sessionId === tab.sessionId),
      busy: runningTabIds.has(tab.sessionId),
      stopping:
        runningTabIds.has(tab.sessionId) && stoppingSessionIds.includes(tab.sessionId),
      pinned: state.sessionUi.pinned.includes(tab.sessionId),
      // T64: a hidden finish marks the session unread; its tab carries the same
      // dot as the sidebar/Home rows so a cross-workspace finished turn stays
      // noticeable even when its workspace is not the displayed one. Muted
      // sessions keep the mark but hide the dot (T31).
      unread: state.sessionUi.unread.includes(tab.sessionId) && !muted,
    };
  });
  const statusText = streamingLabel(board);
  const messageNavOpen = state.messageNavSession !== null &&
    state.messageNavSession === board.activeSessionId && state.view === 'workbench' &&
    state.phase === 'ready' && !state.setupReconfigure && permissionRequest === null &&
    state.secretRequests.pending.length === 0 && state.questions.pending.length === 0 &&
    !state.workspaceOpen && !state.workspaceBusy && !state.modelPickerOpen && !state.paletteOpen &&
    state.pendingSessionId === null && !state.resyncing;
  useEffect(() => {
    if (!messageNavOpen && state.messageNavSession !== null) {
      messageNavFocus.current = null;
      update((s) => ({ ...s, messageNavSession: null }));
    }
  }, [messageNavOpen, state.messageNavSession, update]);
  const showMcpPicker = state.mcpPickerOpen && state.phase === 'ready' && !state.setupReconfigure &&
    permissionRequest === null && !state.secretRequests.pending.length && !state.questions.pending.length;
  useEffect(() => {
    if (state.mcpPickerOpen && !showMcpPicker) {
      mcpPickerFocus.current = null;
      update((s) => ({ ...s, mcpPickerOpen: false }));
    }
  }, [showMcpPicker, state.mcpPickerOpen, update]);
  useEffect(() => {
    if (!state.sessionJobs) jobsFocus.current = null;
  }, [state.sessionJobs]);
  useEffect(() => {
    if (!state.artifactLibrary) artifactFocus.current = null;
  }, [state.artifactLibrary]);
  useEffect(() => {
    if (!state.diagnostics) diagnosticsFocus.current = null;
  }, [state.diagnostics]);
  const modalOpen =
    !!state.importing ||
    state.openCodeImport !== null ||
    state.snoozeDialog !== null ||
    state.pinFolderDialog !== null ||
    state.projectNameTarget !== null ||
    state.tabSectionDialog !== null ||
    state.workspaceAccessDialog !== null ||
    state.secretEditor !== null ||
    state.fast?.status === 'confirming' ||
    state.sideQuestion !== null ||
    state.goalSession !== null ||
    state.workspaceStats !== null ||
    state.usageSession !== null ||
    state.diagnostics !== null ||
    state.artifactLibrary !== null ||
    state.workerActivity !== null ||
    state.sessionJobs !== null ||
    showMcpPicker ||
    messageNavOpen ||
    permissionRequest !== null ||
    state.workspaceOpen ||
    state.paletteOpen ||
    state.modelPickerOpen ||
    state.quickOpenOpen ||
    state.renameOpen ||
    state.deleteTarget !== null ||
    state.rewindTarget !== null ||
    state.moveTarget !== null;
  const navigationKeys = useShortcutSequence(currentKeymap, () => {
    const cur = ref.current;
    if (modalOpen || !canUseWorkbenchOverlay() || displayTransitionLocked(cur) ||
        cur.preferences.keymapOverrides !== state.preferences.keymapOverrides ||
        cur.findOpen || cur.fileViewerOpen || cur.secretEditor || cur.questions.pending.length ||
        cur.secretRequests.pending.length || cur.sessionMenu || cur.worktreeMenuAnchor ||
        cur.projectMenuAnchor || cur.shellMode || cur.setupFromComposer || cur.openCodeImport ||
        cur.modelPickerOpen || cur.quickOpenOpen || cur.messageNavSession || cur.mcpPickerOpen ||
        cur.rewindTarget || cur.secretReview || cur.permissionPending || getContextMenuRequest()) return null;
    return JSON.stringify([workspacePanelOwner(cur), cur.composerRevision, cur.workspaceDock.tab, cur.workspaceDock.open]);
  }, handleKeydown);
  const sidebarPeek = useSidebarPeek({
    enabled: state.preferences.interfaceLayout === 'side' && !state.preferences.sidebarVisible &&
      !modalOpen && !sectionActionBlocked(state) && !state.setupFromComposer,
    owner: state.composerOwner,
    view: state.view,
    held: !!(state.sessionMenu || state.projectMenuAnchor || state.worktreeMenuAnchor),
    onDismiss() {
      const cur = ref.current;
      const panel = '[data-sidebar-preview]';
      if (cur.sessionMenu?.anchor.closest(panel)) closeSessionMenu(false);
      if (cur.projectMenuAnchor?.closest(panel)) closeProjectMenu();
      if (cur.worktreeMenuAnchor?.closest(panel)) closeWorktreeMenu();
      if (getContextMenuRequest()?.anchor?.closest(panel)) hideContextMenu();
      if (cur.tabSelection?.surface === 'recent') clearTabSelection();
    },
  });
  // T38/T72: the native child webview floats above ALL HTML, so App-state
  // overlays that could cover the Browser tab must hide it while they are up.
  // The dock's own tabs/header are not "obscuring": the native view measures
  // only `.browser-content` inside the Browser tab, and any other active dock
  // tab makes `browserActive` false (BrowserPanel also hides on `open=false`).
  // DOM popovers not tracked here (context menu, composer popups, lightbox,
  // toasts) are probed by BrowserPanel's rAF loop instead.
  const browserObscured =
    sidebarPeek.visible || modalOpen ||
    state.questions.pending.length > 0 ||
    state.secretRequests.pending.length > 0 ||
    state.terminalOpen ||
    state.findOpen ||
    state.fileViewerOpen ||
    state.sessionMenu !== null ||
    state.projectMenuAnchor !== null ||
    state.worktreeMenuAnchor !== null;
  const browserActive =
    dockTabOpen(state.workspaceDock, 'browser') &&
    state.view === 'workbench' &&
    state.phase === 'ready' &&
    !state.setupReconfigure &&
    !browserObscured;

  // T45: browser tabs are workbench-scoped. Closing the drawer (browserOpen
  // false) keeps every tab/page alive; leaving the workbench (Home / Search /
  // Settings) or switching workspace destroys all tabs/webviews so no page
  // lingers unseen. Returning to the workbench re-opens a blank tab (or the
  // agent's next browser_navigate/tabs_open does).
  const browserViewRef = useRef(state.view);
  useEffect(() => {
    const previous = browserViewRef.current;
    browserViewRef.current = state.view;
    if (previous === 'workbench' && state.view !== 'workbench' && isTauri()) {
      void closeAllBrowserTabs().catch(() => undefined);
    }
  }, [state.view]);

  const browserWorkspaceRef = useRef(board.workspacePath);
  useEffect(() => {
    if (browserWorkspaceRef.current === board.workspacePath) return;
    browserWorkspaceRef.current = board.workspacePath;
    if (isTauri()) void closeAllBrowserTabs().catch(() => undefined);
  }, [board.workspacePath]);

  const updateBusy = isUpdateInFlight(state.update.phase);
  const breadcrumb = shellBreadcrumb({
    view: state.view,
    ready: state.phase === 'ready',
    setupReconfigure: state.setupReconfigure,
    workspacePath: board.workspacePath,
    sessionTitle: activeTitle,
    projectName: state.projectNames.get(board.workspacePath),
  });
  const projectMenuOpen = state.projectMenuAnchor !== null;
  const sessionMenuSession = useMemo(
    () => state.sessionMenu && currentMenuRow(state, state.sessionMenu),
    [state.sessionMenu, board.sessions, board.activeSession, board.activeSessionId, board.workspacePath,
      state.overview?.sessions, pendingDeletedIds, state.view],
  );
  useLayoutEffect(() => {
    const menu = state.sessionMenu;
    if (menu && (!sessionMenuSession || !menu.anchor.isConnected)) closeSessionMenu(false, menu);
  });
  // T62: the open row menu belongs to another project's session when its
  // workspace differs from the active one (All-projects sidebar / Home /
  // Search rows). The menu then offers `Open session` first + the open-first
  // note; backend actions switch to that project through `open_session_anywhere`.
  const sessionMenuCrossProject =
    state.sessionMenu?.workspacePath !== undefined &&
    !sameProjectPath(state.sessionMenu.workspacePath, board.workspacePath);
  // T78: the row menu offers Stop turn for any running session (including
  // hidden/cross-project rows) and flips to Stopping… while a targeted Stop is
  // in flight.
  const sessionMenuRunning =
    sessionMenuSession !== null && runningSessionIds.includes(sessionMenuSession.id);
  const sessionMenuStopping =
    sessionMenuRunning && stoppingSessionIds.includes(sessionMenuSession.id);
  // T89: the Move session dialog is disabled while its target runs (or is
  // stopping); the current-location line prefers the host's catalog path once
  // loaded, with this render-scope fallback for the loading state.
  const moveTargetRunning =
    state.moveTarget !== null &&
    (runningSessionIds.includes(state.moveTarget.sessionId) ||
      stoppingSessionIds.includes(state.moveTarget.sessionId));
  const moveSessionWorkspacePath =
    state.moveTarget === null
      ? ''
      : board.sessions.some((session) => session.id === state.moveTarget?.sessionId) ||
          board.activeSessionId === state.moveTarget.sessionId
        ? board.workspacePath
        : (state.overview?.sessions.find(
            (session) => session.id === state.moveTarget?.sessionId,
          )?.workspace_path ?? board.workspacePath);
  const deleteRemainingCount = state.deleteTarget
    ? board.sessions.filter(
        (session) =>
          session.parent_id === null &&
          session.id !== state.deleteTarget?.id &&
          !pendingDeletedIds.includes(session.id),
      ).length
    : 0;
  const canGoBack = historyTarget(state, 'back') !== null;
  const canGoForward = historyTarget(state, 'forward') !== null;
  const leaderEnabled = !!currentKeymap.bindings.terminalLeader.length && terminalLeaderAvailable(state);
  const terminalOwner = useMemo(() => terminalChat(board.activeSession), [board.activeSession]);
  const terminalLeader = useMemo<TerminalLeaderConfig | undefined>(() => {
    if (!leaderEnabled) return undefined;
    const origin = { workspacePath: board.workspacePath, activeSessionId: board.activeSessionId };
    const overrides = state.preferences.keymapOverrides;
    const available = () => {
      const cur = ref.current;
      return terminalLeaderAvailable(cur) && sameComposerOrigin(origin, cur.board) &&
        cur.preferences.keymapOverrides === overrides &&
        !document.querySelector('[aria-modal="true"], [data-context-menu], .composer-popup, .plus-menu, .composer-access-menu, .dropdown-menu');
    };
    // Invoke only the requested navigation action. Never synthesize key events
    // that could land in a text field, permission prompt or newly focused PTY.
    return {
      keymap: currentKeymap,
      available,
      run(action) {
        if (!available()) return;
        switch (action) {
          case 'commandPalette': openPalette(); break;
          case 'searchCommands': openPalette('commands'); break;
          case 'openProject': openPalette('quick'); break;
          case 'selectProject': openPalette('projects'); break;
          case 'quickOpen': openQuickOpen(); break;
          case 'searchSessions': handleOpenSearch(''); break;
          case 'openSettings': handleOpenSettings(); break;
          case 'toggleFiles': toggleFilesPanel(); break;
          case 'toggleReview': toggleReview(); break;
          case 'toggleSidebar': toggleSidebar(); break;
          case 'toggleTerminal': toggleTerminalPanel(); break;
          case 'focusComposer': update((s) => ({ ...s, focusSignal: s.focusSignal + 1 })); break;
        }
      },
    };
  }, [leaderEnabled, currentKeymap, state.preferences.keymapOverrides, board.workspacePath, board.activeSessionId, update]);
  const presetShortcut = (slot: ModelSlot) => {
    const binding = currentKeymap.bindings[presetAction(slot)][0];
    return binding ? formatChord(binding, IS_MAC_PLATFORM) : '';
  };
  const presetChoices = state.preferences.modelPresets.map((preset) => ({
    preset,
    label: presetLabel(preset),
    shortcut: presetShortcut(preset.slot),
    disabledReason: presetDisabledReason(state, preset),
  }));
  const currentProfile = state.modelPickerOpen ? currentPreset(state) : null;
  const visibleShells = shellTarget(state);
  const jobs = jobsTarget(state) ? { blocked: jobsBlocked(state) } : undefined;
  const offersFast = fastTarget(board) !== null;
  const selectionBlocked = pickerBlocked(state);
  const reasoningBlocked = effortBlocked(state);
  const speedBlocked = offersFast ? fastBlocked(state) : undefined;
  const accessBlocked = workspaceAccessBlocked(state, workerParent);
  const workspaceChoiceLabel = workspaceAccessLabel(state.workspaceAccess?.enabled ?? null, state.preferences.autoAcceptPermissions);
  const draftBlocked = draftWorktreeBlocked(state);
  const draftShortcut = (id: 'selectDraftWorkspace' | 'chooseDraftBranch' | 'attachReference') => {
    const binding = currentKeymap.bindings[id][0];
    return binding ? formatChord(binding, IS_MAC_PLATFORM) : '';
  };
  const sectionProject = normalizeProjectPath(board.workspacePath);
  const paletteScope = state.paletteOpen ? { ...state, paletteOpen: false } : null;
  const sectionUndo = paletteScope && sectionOffer(paletteScope, sectionProject, 'undo');
  const sectionRedo = paletteScope && sectionOffer(paletteScope, sectionProject, 'redo');
  const paletteCommandList = state.paletteOpen ? paletteCommands({
    draftWorktree: state.view === 'workbench' && !board.activeSessionId ? {
      workspace: draftShortcut('selectDraftWorkspace'),
      branch: draftShortcut('chooseDraftBranch'),
      blocked: draftBlocked,
    } : undefined,
    fast: offersFast ? { armed: state.fast?.status === 'armed', blocked: speedBlocked } : undefined,
    artifactsBlocked: artifactsBlocked(state),
    sideQuestion: { blocked: sideQuestionBlocked(state) },
    workingPlan: { blocked: workingPlanBlocked(state) },
    goal: { blocked: goalBlocked(state) },
    contextUsage: { blocked: usageBlocked(state) },
    workspaceStats: { blocked: statsBlocked(state) },
    diagnosticsBlocked: diagnosticsBlocked(state),
    diagnosticsFiles: isTauri(),
    textRenderingBlocked: settingsActionLocked(state) ? 'Another action is in progress'
      : !resolveTextRendering(state.preferences.textRendering).next ? 'Only Default is supported here' : undefined,
    modelPresets: presetChoices,
    canGoBack,
    canGoForward,
    settingsLocked: navigationLocked(state),
    settingsWindow: isTauri() ? { blocked: settingsWindow.pending || settingsWindowLocked(state) } : undefined,
    chatWindow: isTauri() ? {
      blocked: chatWindowBlocked(state), reopenBlocked: windowActionBlocked(state),
    } : undefined,
    titleGenerationBlocked: titleGenerationBlocked(state),
    importBlocked: importBlockReason({ ...state, paletteOpen: false }),
    shellMode: state.shellMode,
    promptModeBlocked: state.shellMode ? undefined : shellModeBlocked(state),
    hints: shortcuts,
    canNavigateMessages: state.view === 'workbench' && !state.findOpen && turns.some((turn) => turn.request && !turn.steerPending),
    hasSession: board.activeSessionId !== null,
    busy: board.busy,
    inspectorOpen: dockTabOpen(state.workspaceDock, 'inspector'),
    canPrevious:
      adjacentSessionId(visibleSessions, family.rows[0]?.rootId ?? board.activeSessionId, 'previous', state.sessionUi.pinned) !==
      null,
    canNext:
      adjacentSessionId(visibleSessions, family.rows[0]?.rootId ?? board.activeSessionId, 'next', state.sessionUi.pinned) !==
      null,
    // Only the open palette needs this partition. The keyboard handler reads
    // the current inbox independently at invocation time.
    canUnseen: unseenIdsOf(buildInboxModel(inboxInputForState(state, draftsRef.current, hiddenEmptyIds))).length > 0,
    canCycleVariant: board.reasoningVariants.length > 1,
    variantBlocked: reasoningBlocked,
    agentBlocked: selectionBlocked,
    modelBlocked: state.view === 'workbench' ? selectionBlocked : undefined,
    archived: !!board.activeSessionId && isSessionArchived(state.sessionUi, board.activeSessionId),
    worker: workerParent !== null,
    family,
    workerBlocked,
    autoAccept: state.preferences.autoAcceptPermissions,
    workspaceAccess: { label: workspaceChoiceLabel, blocked: accessBlocked },
    hasProject: !!board.workspacePath,
    hasActiveTab: !!state.preferences.activeTabId,
    closeSessionBlocked: state.view === 'workbench' ? sessionCloseBlocked(state) : 'Return to the chat first',
    hasOtherTabs: visibleSessionTabs(state).length > 1,
    canReopenTab: canReopenClosed,
    snoozedCount: state.preferences.snoozedTabs.length,
    sectionHistory: { undo: !!sectionUndo, redo: !!sectionRedo },
    closedSearchShortcut: IS_MAC_PLATFORM ? undefined : 'Ctrl+H',
    canToggleSidebar: state.preferences.interfaceLayout === 'side',
    canCycleAgent: workerParent === null && board.mode !== 'explore' && board.agents.length > 0,
    canAttachFile: !attachFileBlocked(state),
    reference: isTauri() ? { blocked: referenceBlocked(state), shortcut: draftShortcut('attachReference') } : undefined,
    canBackgroundShells: !!visibleShells,
    sessionJobs: jobs,
    cancelling: board.cancelling || runningSessionIdFor(board) !== board.activeSessionId,
  }) : [];
  const projectSwitchLocked =
    state.phase !== 'ready' ||
    state.setupReconfigure ||
    state.pendingSessionId !== null ||
    state.resyncing ||
    updateBusy ||
    board.workspacePath.trim().length === 0;
  // T37: opening/switching worktrees follows the project-switch lock plus any
  // in-flight worktree action; creating/removing additionally waits for a
  // running turn (so Git never races edits the agent is making).
  const worktreeSwitchLocked =
    projectSwitchLocked || state.workspaceBusy || state.worktreeBusy !== null;
  const worktreeMutateLocked = worktreeSwitchLocked || board.busy;
  const worktreeControl = composerWorktreeControl(state.worktrees, state.worktreesError);
  const currentRoot = checkoutRoot(state.worktrees, board.workspacePath);
  const preferredCheckout = checkoutDefaults.find((row) => row.repo_root === currentRoot);
  const checkoutOffer = state.checkoutOffer && sameCheckout(state.checkoutOffer, preferredCheckout) &&
    !state.worktreesError && !state.worktreesLoading && untouchedCheckoutDraft(state)
    ? state.checkoutOffer : undefined;
  const pickerOpen = state.worktreeMenuAnchor !== null;
  const staleWorktrees = state.worktrees !== null && !worktreesForWorkspace(state.worktrees, board.workspacePath);
  const worktreesError = staleWorktrees ? 'These checkouts no longer match this workspace. Refresh the list.' :
    state.worktreesError;
  const draftPickerBlocked = pickerOpen && state.worktreeMenuTarget !== 'name' && !!draftBlocked;
  // T46: quote cards never satisfy the send rule; `hasSendablePrompt` is the
  // shared pure predicate (raw prompt text or image attachments), used by
  // Composer's Send/Enter/Queue enablement and App's handleSend guard too.
  const staged = useMemo(() => stagedMedia(state.pendingAttachments), [state.pendingAttachments]);
  const checked = draftMedia(state, staged);
  // Streaming turns should not invalidate the memoized composer while its
  // compatibility, limits and warnings stay unchanged.
  const media = useMemo(() => checked, [checked.input, checked.blocked, checked.warning, checked.command]);
  const canSend =
    workerParent === null &&
    !media.blocked && !state.selection && !state.switchingEffort &&
    !state.attachmentRead &&
    state.phase === 'ready' &&
    !board.busy &&
    !state.resyncing &&
    !state.enablingEditing &&
    permissionRequest === null &&
    hasSendablePrompt(state.draft, state.pendingAttachments.length);
  const usage = contextDetails(board.contextHistory, telemetry, board.modelId, board.models);
  const composerCommands = useMemo(
    () => buildDesktopCommands(state.composerMenu, offersFast),
    [state.composerMenu, offersFast],
  );
  // T57: when the draft starts with a connected MCP prompt command, show the
  // prompt name, usage line and any positional-argument validation error under
  // the textarea (the send boundary re-validates and never sends raw args).
  const mcpPromptHint = useMemo(() => {
    const match = resolveMcpDraft(state.mcpBinding, state.draft, state.composerMenu?.mcp_prompts ?? []);
    if (match === null || 'error' in match) return null;
    const validated = buildMcpPromptArguments(match.prompt, match.args);
    return {
      title: `${match.prompt.server}/${match.prompt.name}`,
      usage: mcpPromptUsage(match.prompt),
      error: validated.error,
    };
  }, [state.draft, state.composerMenu, state.mcpBinding]);
  const composerFiles = state.composerMenu?.files ?? NO_FILES;
  const composerSkills = state.composerMenu?.skills ?? NO_SKILLS;

  // Cheap transcript change signal for the auto-follow effect. Turns are
  // immutable: every delta, tool update, status change or resync replaces the
  // `turns` array, so its identity is an O(1) content revision. This replaces
  // the previous per-render walk over every turn/block/tool (~0.2 ms at 1,000
  // turns on every render); the effect re-runs on the same transcript changes.
  const contentRevision = turns;

  // T27: context-menu modules (edit/link/message menus) emit toasts through a
  // tiny bridge; forward them to the existing toast stack (one subscription).
  useEffect(() => subscribeToasts((kind, text) => pushToast(kind, text)), []);

  const showingToasts = state.toasts.length > 0;
  useLayoutEffect(() => {
    const stack = toastStackRef.current;
    if (!showingToasts || !stack || modalOpen) return;
    const dock = state.view === 'workbench'
      ? document.querySelector<HTMLElement>('.composer-stage .composer-dock, .new-thread-stage .composer-dock')
      : null;
    return watchToastPlacement(stack, dock);
  }, [showingToasts, modalOpen, state.view, state.phase, state.composerOwner, state.workspaceDock,
    turns.length > 0, state.preferences.zoom]);

  // T31: opening/viewing the workbench thread clears its unread mark. Runs only
  // when the route/session changes (not when the mark itself changes), so
  // "Mark as unread" on the active thread stays visible until it is reopened.
  useEffect(() => {
    if (state.phase !== 'ready' || state.setupReconfigure) return;
    if (state.view !== 'workbench') return;
    const activeId = state.board.activeSessionId;
    if (activeId === null) return;
    if (state.pendingDelete?.hiddenIds.includes(activeId)) return;
    clearSessionUnread(activeId);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.phase, state.view, state.board.activeSessionId, state.setupReconfigure]);

  // T31: leaving the app (unmount/reload) only cancels the undo timer — nothing
  // was sent to the backend, so the pending thread is still there next launch.
  useEffect(
    () => () => {
      pendingDeleteControllerRef.current?.dispose();
      pendingDeleteControllerRef.current = null;
      pendingDeleteHomeRef.current = null;
    },
    [],
  );

  // T17: when find opens, focus (and select on mod+f) the compact input.
  useEffect(() => {
    if (state.findOpen) {
      const input = findInputRef.current;
      input?.focus();
      // Opening a search result also mounts Composer, which focuses its
      // input in a microtask. Only reclaim that initial automatic focus.
      if (state.findMessage && input) queueMicrotask(() => {
        if (input === findInputRef.current && ref.current.findOpen && input.isConnected &&
            document.activeElement?.matches('.composer-input')) input.focus();
      });
    } else {
      findReturnFocusRef.current = null;
    }
  }, [state.findOpen]);

  // The query cache is local to an open Find in a single composer. Text
  // mutations are coalesced once per frame, including streamed Markdown and
  // details toggled without a transcript event. The overlay is a sibling of
  // content, so painting highlights cannot request another scan.
  const findScan = useMemo(
    () => state.findOpen && state.findQuery.trim() ? createTranscriptScanner(state.findQuery) : null,
    [state.findOpen, state.findQuery, state.composerOwner],
  );
  // A result can be hundreds of screens away. Land on its first
  // highlight directly, then keep normal Find navigation and motion.
  const searchArrival = useRef<FindOverlayRect[] | null>(null);
  const navigateFind = useRef<(() => void) | null>(null);
  const hasTranscript = turns.length > 0 || workerParent !== null;
  useLayoutEffect(() => {
    const content = scrollContentRef.current;
    const scroller = scrollerRef.current;
    if (!findScan || !content || !scroller) {
      if (state.findOpen && state.findTotal) {
        update((s) => ({ ...s, findTotal: 0, findIndex: 0, findRects: [], findPreviewRows: [] }));
      }
      return;
    }
    let measured = -1;
    let frame = 0;
    const refresh = (navigate = false) => {
      const cur = ref.current;
      if (cur.composerOwner !== state.composerOwner || !cur.findOpen ||
          cur.findQuery !== state.findQuery || content !== scrollContentRef.current ||
          (navigate && measured === cur.findIndex)) return;
      // A stream edit can land in the same task as Next, before the
      // observer callback. Drain those records before trusting the index.
      const reuse = navigate && !frame && !mutations.takeRecords().length;
      if (frame) {
        cancelAnimationFrame(frame);
        frame = 0;
      }
      const scan = findScan(content, scroller, cur.findIndex, cur.preferences.findPreviews,
        reuse ? 'navigate' : 'refresh', cur.findMessage);
      if (cur.findMessage && scan.targetIndex === undefined) {
        // The stored text can be a hidden Markdown URL or no longer
        // rendered. Never substitute another message matching the query.
        update((s) => ({ ...s, findOpen: false, findMessage: undefined, findQuery: '', followLatest: true }));
        return;
      }
      searchArrival.current = cur.findMessage ? scan.rects : null;
      measured = scan.targetIndex ?? Math.max(0, Math.min(scan.total - 1, cur.findIndex));
      update((s) => ({
        ...s, findMessage: undefined, findTotal: scan.total, findRects: scan.rects, findPreviewRows: scan.previews,
        findIndex: measured,
      }));
    };
    const schedule = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => { frame = 0; refresh(); });
    };
    const mutations = new MutationObserver(schedule);
    mutations.observe(content, {
      childList: true, subtree: true, characterData: true, attributes: true,
      attributeFilter: ['hidden', 'aria-hidden', 'open', 'class', 'style'],
    });
    const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
    resize?.observe(scroller);
    resize?.observe(content);
    window.addEventListener('resize', schedule);
    content.addEventListener('scroll', schedule, true);
    navigateFind.current = () => refresh(true);
    refresh();
    return () => {
      navigateFind.current = null;
      mutations.disconnect();
      resize?.disconnect();
      content.removeEventListener('scroll', schedule, true);
      window.removeEventListener('resize', schedule);
      cancelAnimationFrame(frame);
    };
  }, [findScan, hasTranscript, state.preferences.findPreviews, state.preferences.zoom,
    state.workspaceDock, update]);
  useLayoutEffect(() => { navigateFind.current?.(); }, [state.findIndex]);

  // Bring the active match into view (centered in the transcript scroller).
  const centeredFind = useRef<string | null>(null);
  useEffect(() => {
    if (!state.findOpen || state.findTotal === 0 || state.findQuery.trim().length === 0) {
      centeredFind.current = null;
      return;
    }
    const scroller = scrollerRef.current;
    if (!scroller) return;
    const current = state.findRects.find((rect) => rect.index === state.findIndex);
    if (!current) return;
    const targetKey = JSON.stringify([state.findQuery, state.findIndex, current.top, current.height, scroller.clientHeight]);
    if (centeredFind.current === targetKey) return;
    centeredFind.current = targetKey;
    const arriving = searchArrival.current === state.findRects;
    searchArrival.current = null;
    const max = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
    const target = Math.min(
      max,
      Math.max(0, current.top + current.height / 2 - scroller.clientHeight / 2),
    );
    const reduce =
      state.preferences.reduceMotion === 'on' ||
      (state.preferences.reduceMotion === 'system' &&
        typeof window.matchMedia === 'function' &&
        window.matchMedia('(prefers-reduced-motion: reduce)').matches);
    try {
      scroller.scrollTo({ top: target, behavior: arriving || reduce ? 'auto' : 'smooth' });
    } catch {
      scroller.scrollTop = target;
    }
  }, [
    state.findOpen,
    state.findIndex,
    state.findTotal,
    state.findRects,
    state.findQuery,
    state.preferences.reduceMotion,
  ]);

  // Only meaningful status is rendered in the top bar: an idle session has no
  // status badge at all (the OpenCode-style quiet default).
  const runBadge: { label: string; tone: 'muted' | 'warn' | 'info'; spinning: boolean } | null =
    state.phase === 'loading'
      ? { label: 'Starting', tone: 'muted', spinning: true }
      : state.setupReconfigure
        ? { label: 'Setup', tone: 'warn', spinning: false }
        : state.phase === 'setup'
          ? { label: 'Get started', tone: 'info', spinning: false }
          : board.cancelling
            ? { label: 'Stopping', tone: 'warn', spinning: true }
            : board.busy
              ? { label: 'Running', tone: 'info', spinning: true }
              : state.resyncing
                ? { label: 'Syncing', tone: 'info', spinning: true }
                : null;
  const usageVisible = board.activeSessionId !== null &&
    (usage.total > 0 || usage.cost > 0 || usage.last.status !== 'empty');
  const hasSelectedTool = toolSelected !== null;
  // T72: the unified dock's transient state, shared by the top-right controls
  // and the dock itself (only one tab can ever be showing).
  const filesDockActive = dockTabOpen(state.workspaceDock, 'files');
  const reviewDockActive = dockTabOpen(state.workspaceDock, 'review');
  const browserDockActive = dockTabOpen(state.workspaceDock, 'browser');
  const inspectorDockActive = dockTabOpen(state.workspaceDock, 'inspector');
  const panelScope = workspacePanelOwner(state);
  const diagnosticActions = useMemo(() => ({
    scope: panelScope,
    workspace: board.workspacePath,
    async open(issue: DiagnosticTarget, anchor: HTMLButtonElement) {
      const origin = ref.current;
      const workspace = origin.board.workspacePath;
      const location = diagnosticLocation(workspace, origin.board.diagnostics, issue);
      const available = () => {
        const cur = ref.current;
        return !!cur.board.activeSessionId && cur.board.activeSession?.id === cur.board.activeSessionId &&
          cur.phase === 'ready' && !cur.resyncing && !cur.setupReconfigure && !selectionTransition(cur) &&
          dockTabOpen(cur.workspaceDock, 'inspector') && workbenchInputAvailable(cur) && !getContextMenuRequest() &&
          sameFileOwner(origin, cur) && workspacePanelOwner(cur) === panelScope &&
          anchor.isConnected && !anchor.closest('[inert], [hidden]') &&
          diagnosticLocation(workspace, cur.board.diagnostics, issue)?.path === location?.path;
      };
      if (!location || !available()) return;
      await openBoundSource(workspace, location, anchor, available, issue);
    },
  }), [panelScope, board.workspacePath]);

  const handleBrowserQuote = useCallback((draft: QuoteDraft) =>
    panelScope === workspacePanelOwner(ref.current) && !quoteCommentLocked(ref.current) &&
      handleAddQuote(draft),
  [panelScope, handleAddQuote]);
  const dockScope = state.preferences.rememberChatPanels
    ? JSON.stringify([board.workspacePath, board.activeSessionId, board.activeSession?.id]) : undefined;
  useLayoutEffect(() => {
    const origins = panelOrigins.current;
    if (!state.workspaceDock.open || origins.dock?.owner !== panelScope) delete origins.dock;
    if (!state.terminalOpen || origins.terminal?.owner !== panelScope) delete origins.terminal;
  }, [panelScope, state.workspaceDock.open, state.terminalOpen]);
  const workbenchActionsVisible =
    state.phase === 'ready' && state.view === 'workbench' && !state.setupReconfigure;

  // --- Effects -------------------------------------------------------------
  // Load the composer menu (built-in + custom slash commands and workspace
  // files) when the runtime becomes ready and whenever the workspace or model
  // is rebuilt. Popup opens also refresh it (debounced in refreshComposerMenu).
  useEffect(() => {
    if (state.phase !== 'ready') return;
    composerMenuAtRef.current = 0;
    void refreshComposerMenu(true);
  }, [state.phase, board.workspacePath, board.modelId]);

  // T52: custom subagent definitions are read from the workspace
  // (`.opencode/agents/*.md`) and the global config dir, so refresh the
  // settings overview when the runtime becomes ready or the workspace changes.
  // This keeps the read-only Custom subagents list in Settings → Models in
  // sync after a workspace switch (model/quota saves already refresh it).
  useEffect(() => {
    if (state.phase !== 'ready') return;
    void refreshSettingsOverview();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.phase, board.workspacePath]);

  const syncTray = useMemo(() => trayPreferenceSync(setCloseToTray), []);
  useEffect(() => {
    if (!windowsCaption) return;
    const enabled = state.preferences.closeToTray;
    return syncTray(enabled, () => {
      if (ref.current.preferences.closeToTray !== enabled) return;
      if (enabled) updatePreferences({ closeToTray: false });
      pushToast('error', enabled
        ? 'Windows could not create the tray icon. Close to tray is off.'
        : 'Could not change the tray setting. Reopen TruongCode to apply it.');
    });
  }, [state.preferences.closeToTray, syncTray]);

  useEffect(() => {
    if (!isTauri()) return;
    ensureWindowStateWatcher();
    if (!windowsCaption) return;
    document.documentElement.classList.add('tauri-frameless');
    document.body.classList.add('tauri-transparent');
    return () => {
      document.documentElement.classList.remove('tauri-frameless');
      document.body.classList.remove('tauri-transparent');
    };
  }, []);

  // Follow a new session or an opted-in request. Transcript flushes keep
  // the reader's current scroll position when following is paused.
  useEffect(() => {
    const current = ref.current;
    if (current.phase !== 'ready') return;
    const sessionKey = current.board.activeSessionId ?? '';
    const turnCount = current.board.turns.length;
    const switched = sessionKey !== lastSessionKeyRef.current;
    const added = turnCount > lastTurnCountRef.current;
    lastSessionKeyRef.current = sessionKey;
    lastTurnCountRef.current = turnCount;
    let follow = current.followLatest;
    if (switched && !follow && current.findOpen && current.findQuery) return;
    if (switched || (added && current.preferences.scrollToBottomOnSubmit)) {
      promptCursor.current = null;
      if (current.messageNavAnnouncement) update((s) => ({ ...s, messageNavAnnouncement: null }));
      follow = true;
      update((s) =>
        s.followLatest && !s.showJump ? s : { ...s, followLatest: true, showJump: false },
      );
    }
    if (follow) {
      queueMicrotask(() => {
        const scroller = scrollerRef.current;
        if (scroller && ref.current.followLatest) {
          scroller.scrollTop = scroller.scrollHeight;
        }
      });
    }
  }, [contentRevision, board.activeSessionId, state.view, state.phase, update]);

  // Late layout changes (Shiki highlight swap, wrapped diff rows) must keep
  // the transcript pinned while follow mode is on.
  useEffect(() => {
    if (state.phase !== 'ready' || state.view !== 'workbench') return;
    const content = scrollContentRef.current;
    if (!content || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      const scroller = scrollerRef.current;
      if (scroller && ref.current.followLatest) {
        scroller.scrollTop = scroller.scrollHeight;
      }
    });
    observer.observe(content);
    return () => observer.disconnect();
  }, [state.phase, state.view]);

  // While a modal is open the app frame is inert, so the browser blurs the
  // previously focused control. A reader behind the approval remains modal
  // and can restore its own active control when the dialog closes.
  useEffect(() => {
    if (lastPermissionIdRef.current !== null && permissionId === null && !ref.current.sessionJobs) {
      if (!ref.current.fileViewerOpen) update((s) => ({ ...s, focusSignal: s.focusSignal + 1 }));
      else if (document.activeElement === document.body) {
        const viewer = document.querySelector('.file-viewer-layer:not([inert])');
        (viewer?.querySelector<HTMLElement>('[data-source-editor] textarea') ??
          viewer?.querySelector<HTMLElement>('.file-viewer-close'))?.focus({ preventScroll: true });
      }
    }
    lastPermissionIdRef.current = permissionId;
  }, [permissionId, update]);

  // The project switcher is a popover, not a modal: close it whenever a real
  // dialog takes focus so it can never sit above the workspace/permission
  // dialogs (which make the app frame inert).
  useEffect(() => {
    if (!state.workspaceOpen && permissionId === null) return;
    update((s) =>
      s.projectMenuAnchor === null && s.worktreeMenuAnchor === null
        ? s
        : {
            ...s,
            projectMenuAnchor: null,
            worktreeMenuAnchor: null,
            worktreeCreateError: null,
            worktreeActionError: null,
          },
    );
  }, [state.workspaceOpen, permissionId, update]);

  // T37: the worktree picker belongs to the new-thread composer; dismiss it
  // when another view takes over or onboarding starts.
  useEffect(() => {
    if (state.worktreeMenuAnchor === null) return;
    if (
      state.view === 'workbench' &&
      state.phase === 'ready' &&
      !state.setupReconfigure
    ) {
      return;
    }
    update((s) =>
      s.worktreeMenuAnchor === null
        ? s
        : {
            ...s,
            worktreeMenuAnchor: null,
            worktreeCreateError: null,
            worktreeActionError: null,
          },
    );
  }, [state.view, state.phase, state.setupReconfigure, state.worktreeMenuAnchor, update]);

  // T37: refresh the worktree inventory whenever the active workspace changes
  // (bootstrap, project switch, worktree open/create). The request sequence
  // drops stale responses from the previous repository; `reset` clears stale
  // form/confirm state from the old workspace.
  useEffect(() => {
    if (state.phase !== 'ready' || state.setupReconfigure) return;
    if (state.board.workspacePath.trim().length === 0) return;
    void refreshWorktrees(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.phase, state.setupReconfigure, state.board.workspacePath]);

  actionsRef.current = {
    loadInitial,
    refreshAppVersion,
    handleOpenHome,
    handleOpenSearch,
    refreshHomeOverview,
    openProjectSwitcherContextMenu,
    handleAgentEvent,
    handleQuestionAsked,
    handleQuestionResolved,
    handleSecretRequested,
    handleSecretResolved,
    handleMcpAuthEvent,
    handleMcpCatalogEvent,
    handleWorkspaceFilesChanged,
    handleWindowFocus,
    handleUpdateProgress,
    handleKeydown,
    handleForkFromMessage,
    handleRewindToMessage,
    reviewRequestDraft,
    openSessionLink,
    openSessionChipMenu,
  };

  // --- Mount / listeners ---------------------------------------------------
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    let unlistenUpdates: (() => void) | null = null;
    let unlistenBrowserPanel: (() => void) | null = null;
    const windowListeners: Array<() => void> = [];
    let unlistenQuestions: (() => void) | null = null;
    let unlistenSecrets: (() => void) | null = null;
    let unlistenMcpAuth: (() => void) | null = null;
    let unlistenMcpCatalog: (() => void) | null = null;
    let unlistenWorkspaceFiles: (() => void) | null = null;

    reducedMotionRef.current = window.matchMedia('(prefers-reduced-motion: reduce)').matches;

    const mediaQuery = window.matchMedia('(max-width: 1259px)');
    const applyNarrow = () => {
      const next = mediaQuery.matches;
      update((s) => (s.narrow === next ? s : { ...s, narrow: next }));
    };
    applyNarrow();
    mediaQuery.addEventListener('change', applyNarrow);

    const onKeydown = (event: KeyboardEvent) => actionsRef.current.handleKeydown(event);
    const onFocus = () => {
      deltaCoalescerRef.current?.setHidden(streamDocumentHidden());
      windowFocusedRef.current = true;
      actionsRef.current.handleWindowFocus();
    };
    const disarmPanelClose = () => { panelClosedAt.current = null; };
    const onBlur = () => {
      focusReturnTicket.current += 1;
      disarmPanelClose();
      windowFocusedRef.current = false;
      if (draftRead.current) {
        draftRead.current.release();
        draftRead.current = null;
      }
    };
    const onVisibility = () => {
      const hidden = streamDocumentHidden();
      if (hidden) windowFocusedRef.current = false;
      deltaCoalescerRef.current?.setHidden(hidden);
    };
    // System colour scheme follows the OS live (resolvedScheme attr drives CSS).
    const schemeQuery =
      typeof window.matchMedia === 'function'
        ? window.matchMedia('(prefers-color-scheme: light)')
        : null;
    const onSchemeChange = () => {
      applyPreferencesToDocument(ref.current.preferences);
    };
    schemeQuery?.addEventListener?.('change', onSchemeChange);
    window.addEventListener('keydown', onKeydown);
    window.addEventListener('pointerdown', disarmPanelClose, true);
    window.addEventListener('focus', onFocus);
    window.addEventListener('blur', onBlur);
    document.addEventListener('visibilitychange', onVisibility);

    // Version + update progress are additive: a plain browser preview (or a
    // host where the update backend is not present) must never block the app.
    void actionsRef.current.refreshAppVersion();
    void listenUpdateProgress((progress) => actionsRef.current.handleUpdateProgress(progress))
      .then((stop) => {
        if (disposed) {
          stop();
        } else {
          unlistenUpdates = stop;
        }
      })
      .catch(() => undefined);

    // T38/T72: agent browser tools ask the workbench to reveal the Browser tab
    // when they open a page (the page is created hidden if the panel was
    // closed, so it must never load unseen). Opening from here brings the
    // workbench forward and switches the unified dock to the Browser tab;
    // it only works in a ready shell.
    if (isTauri()) {
      for (const event of ['chat-window-closed', 'chat-window-reopened'] as const) {
        void listenChatWindowHistory(event, (payload) => {
          if (disposed) return;
          if (event === 'chat-window-closed') notifyClosedWindow(payload);
          else {
            const receipt = closedWindowReceipt(payload);
            if (receipt) retireWindowNotice(receipt);
          }
        }).then((stop) => {
          if (disposed) stop();
          else windowListeners.push(stop);
        }).catch(() => {
          // The palette remains available without optional close notices.
        });
      }
    }
    void listenBrowserShowPanel(() => {
      const cur = ref.current;
      if (cur.phase !== 'ready' || cur.setupReconfigure) return;
      if (dockTabOpen(cur.workspaceDock, 'browser') && cur.view === 'workbench') return;
      openBrowser(browserTriggerRef.current);
    })
      .then((stop) => {
        if (disposed) {
          stop();
        } else {
          unlistenBrowserPanel = stop;
        }
      })
      .catch(() => undefined);

    // T43: question lifecycle events. Registered before `loadInitial` so a
    // question asked while the shell is booting is not lost; the pending
    // query inside `loadInitial` covers anything emitted before listeners exist.
    void listenQuestionEvents(
      (payload) => actionsRef.current.handleQuestionAsked(payload),
      (payload) => actionsRef.current.handleQuestionResolved(payload),
    )
      .then((stop) => {
        if (disposed) {
          stop();
        } else {
          unlistenQuestions = stop;
        }
      })
      .catch(() => undefined);

    // T111: masked secret-request lifecycle events. Registered before
    // `loadInitial` so a request asked while the shell is booting is not lost;
    // the `pending_secret_requests` query inside `loadInitial` covers anything
    // emitted before listeners exist.
    void listenSecretRequestEvents(
      (payload) => actionsRef.current.handleSecretRequested(payload),
      (payload) => actionsRef.current.handleSecretResolved(payload),
    )
      .then((stop) => {
        if (disposed) {
          stop();
        } else {
          unlistenSecrets = stop;
        }
      })
      .catch(() => undefined);

    // T67: MCP OAuth sign-in state changes (`pending` → `authorized`/`error`).
    // Registered before `loadInitial` so a fast sign-in cannot be missed.
    void listenMcpAuthChanged((payload) => actionsRef.current.handleMcpAuthEvent(payload))
      .then((stop) => {
        if (disposed) {
          stop();
        } else {
          unlistenMcpAuth = stop;
        }
      })
      .catch(() => undefined);

    // T87: live MCP catalog changes (list_changed refetches, resources/updated,
    // subscription changes). Registered before `loadInitial` like the auth
    // listener so a fast notification cannot be missed.
    void listenMcpCatalogChanged((payload) => actionsRef.current.handleMcpCatalogEvent(payload))
      .then((stop) => {
        if (disposed) {
          stop();
        } else {
          unlistenMcpCatalog = stop;
        }
      })
      .catch(() => undefined);

    // T105: real workspace filesystem changes (debounced host batches). The
    // handler refreshes the open FileViewer, Files tree, Quick Open and the
    // palette's Files section; other workspaces and closed surfaces are
    // ignored. Registered before `loadInitial` like the other live listeners.
    void listenWorkspaceFilesChanged((payload) =>
      actionsRef.current.handleWorkspaceFilesChanged(payload),
    )
      .then((stop) => {
        if (disposed) {
          stop();
        } else {
          unlistenWorkspaceFiles = stop;
        }
      })
      .catch(() => undefined);

    void (async () => {
      try {
        // Subscribe before the first command so no runtime event can be missed.
        unlisten = await listenAgentEvents((event) => actionsRef.current.handleAgentEvent(event));
        if (disposed) {
          unlisten();
          return;
        }
        await actionsRef.current.loadInitial();
      } catch (reason) {
        if (disposed) return;
        update((s) => ({
          ...s,
          startupError: describeError(reason),
          phase: 'setup',
        }));
      }
    })();

    return () => {
      disposed = true;
      archiveSync.invalidate();
      archiveHistory.clear();
      archiveReplay.current = null;
      archiveToast.current = null;
      mediaQuery.removeEventListener('change', applyNarrow);
      schemeQuery?.removeEventListener?.('change', onSchemeChange);
      window.removeEventListener('keydown', onKeydown);
      window.removeEventListener('pointerdown', disarmPanelClose, true);
      window.removeEventListener('focus', onFocus);
      window.removeEventListener('blur', onBlur);
      document.removeEventListener('visibilitychange', onVisibility);
      unlisten?.();
      unlistenUpdates?.();
      unlistenBrowserPanel?.();
      for (const stop of windowListeners) stop();
      windowToasts.current.clear();
      unlistenQuestions?.();
      unlistenSecrets?.();
      unlistenMcpAuth?.();
      unlistenMcpCatalog?.();
      unlistenWorkspaceFiles?.();
      // T105: drop any pending filesystem-watch debounce timers on unmount.
      watchSchedulerRef.current?.cancel();
      // Deliver the last buffered deltas before the shell unmounts, then stop.
      deltaCoalescerRef.current?.dispose();
      deltaCoalescerRef.current = null;
      for (const timer of toastTimersRef.current.values()) {
        window.clearTimeout(timer);
      }
      toastTimersRef.current.clear();
      if (backgroundResyncTimerRef.current !== null) {
        window.clearTimeout(backgroundResyncTimerRef.current);
        backgroundResyncTimerRef.current = null;
      }
    };
  }, [update]);

  // Interface chime: play only when the new-thread wordmark newly appears
  // (entering the workbench on an empty draft), never on every update; the
  // preference is read at trigger time so toggling it elsewhere doesn't chime.
  useEffect(() => {
    const cur = ref.current;
    const isNew =
      cur.phase === 'ready' && cur.view === 'workbench' && cur.board.turns.length === 0;
    if (isNew && !wasEmptyThreadRef.current && cur.preferences.soundInterface) {
      playSoundForPreferences('interface', cur.preferences);
    }
    wasEmptyThreadRef.current = isNew;
  }, [state.phase, state.view, state.board.turns.length]);

  // --- Render --------------------------------------------------------------
  // T22/T66 interface layout: Top tabs hides the sidebar and shows the top bar;
  // Side tabs keeps the sidebar (full, or the compact rail when ⇧⌘B hides it);
  // Inbox keeps the sidebar open with the status-sorted Inbox in place of the
  // project rail and hides the top tab strip (tab state is kept for switching
  // back). Setup/reconfigure always use the side shell so onboarding keeps its
  // layout.
  const topLayoutActive =
    state.preferences.interfaceLayout === 'top' &&
    state.phase === 'ready' &&
    !state.setupReconfigure;
  const inboxLayoutActive =
    state.preferences.interfaceLayout === 'inbox' &&
    state.phase === 'ready' &&
    !state.setupReconfigure;
  // Share the fixed Mod+digit dispatch order, including exact duplicate
  // views and the active / running exceptions inside folded sections.
  const numberedTabs = state.phase === 'ready' && !state.setupReconfigure && !inboxLayoutActive &&
    (topLayoutActive || state.view === 'workbench') && !modalOpen && !state.fileViewerOpen &&
    !state.findOpen && !state.tabSelection && !state.setupFromComposer && !state.workspaceBusy &&
    !state.resyncing && !state.sessionMenu && !state.projectMenuAnchor && !state.worktreeMenuAnchor &&
    !state.secretRequests.pending.length && !state.questions.pending.length
    ? visibleSessionTabs(state, tabOwners, runningTabIds) : undefined;
  const sideLayout = !topLayoutActive;
  const showSidebar = sideLayout && (inboxLayoutActive || state.preferences.sidebarVisible);
  const showRail = sideLayout && !showSidebar;
  function applicationMenuLocked(cur: AppState) {
    return settingsActionLocked(cur) || cur.worktreeBusy || cur.fileViewerOpen || cur.attachmentRead ||
      cur.setupFromComposer || cur.permissionPending || cur.sessionMenu || cur.projectMenuAnchor ||
      cur.worktreeMenuAnchor || cur.modelPickerOpen || cur.paletteOpen || cur.quickOpenOpen;
  }
  const applicationMenu = IS_MAC_PLATFORM || state.phase !== 'ready' || state.setupReconfigure ? null : {
    owner: state.composerOwner, view: state.view, f10: !currentKeymap.byChord.F10,
    disabled: modalOpen || !!applicationMenuLocked(state),
    current: () => {
      const cur = ref.current;
      return !applicationMenuLocked(cur) && state.view === cur.view && state.composerOwner === cur.composerOwner &&
        state.preferences.activeTabId === cur.preferences.activeTabId && sameComposerOrigin(state.board, cur.board);
    },
    shortcuts,
    modelBlocked: pickerBlocked(state.view === 'workbench' ? state : { ...state, view: 'workbench' }),
    onCommands: (origin: HTMLElement) => openPalette('all', origin),
    onProject: (origin: HTMLElement) => openPalette('quick', origin),
    onModel: openModelPicker, onNew: onNewSessionStable, onSearch: onOpenSearchStable,
    onHome: onOpenHomeStable, onSettings: handleOpenSettings,
  };
  const frameClass = [
    'app-window-frame studio-shell',
    inboxLayoutActive ? 'layout-inbox' : topLayoutActive ? 'layout-top' : 'layout-side',
    showRail ? 'sidebar-collapsed' : '',
    nativeMacTitlebar ? 'native-titlebar' : '',
    windowsCaption ? 'windows-caption' : '',
  ]
    .filter(Boolean)
    .join(' ');

  // In-panel active-session header (T8): small project icon + Project / Title
  // breadcrumb + a ⋯ session-actions trigger at the left; run status, usage,
  // undo and inspector stay at the right. No global top bar exists any more.
  const sessionMenuOpenForActive =
    board.activeSessionId !== null && state.sessionMenu?.sessionId === board.activeSessionId;

  const undoDisabled = !board.activeSessionId || workerParent !== null || board.busy || state.undoing || state.resyncing;
  const redoDisabled = !board.activeSessionId || workerParent !== null || board.busy || state.redoing || state.resyncing;
  const artifactsDisabled = state.resyncing || !!artifactsBlocked(state);
  const headerBadges = [
    runBadge?.label, board.mode === 'explore' ? 'Explore' : '',
    diagnosticsCount.total ? diagnosticsCount.total + ' diag' : '',
    board.warnings.length ? pluralize(board.warnings.length, 'warning') : '',
  ].filter((label): label is string => !!label);

  function openHeaderActions(anchor: HTMLButtonElement) {
    const header = anchor.closest('.session-panel-header');
    const owner = state.composerOwner;
    const current = () => {
      const cur = ref.current;
      return anchor.isConnected && !anchor.closest('[inert]') && cur.composerOwner === owner &&
        cur.phase === 'ready' && cur.view === 'workbench' && !cur.setupReconfigure && !cur.workspaceBusy &&
        cur.pendingSessionId === null && !cur.navigating && !currentPermission(cur.board.permissions);
    };
    if (!header || !current()) return;
    // Measure only on demand. Container queries decide what fits in this
    // particular chat column, including zoom, sidebar and open dock width.
    const folded = (selector: string) => !header.querySelector(selector)?.getClientRects().length;
    const navigation: ContextMenuItem[] = [];
    if (folded('.session-navigation')) {
      navigation.push(
        { id: 'back', label: 'Go back', icon: ArrowLeft, enabled: canGoBack, shortcut: shortcuts.goBack,
          onSelect: () => void navigateHistory('back') },
        { id: 'forward', label: 'Go forward', icon: ArrowRight, enabled: canGoForward, shortcut: shortcuts.goForward,
          onSelect: () => void navigateHistory('forward') },
      );
    }
    if (breadcrumb.project !== null && folded('.session-crumb-project')) {
      navigation.push({ id: 'project', label: 'Switch project…', icon: Folder, enabled: !projectSwitchLocked,
        onSelect: () => openProjectMenu(anchor) });
    }
    navigation.push({ id: 'commands', label: 'Command palette', icon: Search, shortcut: shortcuts.palette,
      onSelect: () => openPalette('all', anchor) });
    const chat: ContextMenuItem[] = [];
    if (activeWorkers) {
      chat.push({ id: 'worker-activity', label: 'Active workers', icon: Activity,
        enabled: !workersUnavailable, onSelect: () => openWorkerActivity(anchor) });
    }
    if (family.rows.length) {
      chat.push({ id: 'workers', label: 'Browse workers', icon: GitBranch, shortcut: shortcuts.workerSessions,
        enabled: !workerBlocked, onSelect: () => browseWorkers(anchor) });
    }
    if (board.activeSessionId && workerParent === null) {
      chat.push({ id: 'artifacts', label: 'Open chat artifacts', icon: Library,
        enabled: !artifactsDisabled, onSelect: () => openArtifacts(anchor) });
    }
    if (jobs) {
      chat.push({ id: 'session-jobs', label: 'Background jobs', icon: Activity,
        enabled: !jobs.blocked, onSelect: () => openSessionJobs(anchor) });
    }
    const panels: ContextMenuItem[] = [];
    if (folded('.dock-trigger-group')) {
      panels.push(
        { id: 'files', label: dockTriggerLabel('files', filesDockActive), icon: FolderTree,
          shortcut: shortcuts.files, onSelect: () => toggleFilesPanel(anchor) },
        { id: 'review', label: dockTriggerLabel('review', reviewDockActive), icon: FileDiff,
          shortcut: shortcuts.review, onSelect: () => reviewDockActive ? closeReview() : openReview(anchor) },
        { id: 'browser', label: dockTriggerLabel('browser', browserDockActive), icon: Globe2,
          shortcut: shortcuts.browser, onSelect: () => browserDockActive ? closeBrowser() : openBrowser(anchor) },
        { id: 'inspector', label: dockTriggerLabel('inspector', inspectorDockActive), icon: Wrench,
          onSelect: () => toggleInspector(anchor) },
        { id: 'dock', label: dockToggleLabel(state.workspaceDock.open, state.workspaceDock.tab),
          icon: PanelRight, onSelect: () => toggleDock(anchor) },
      );
    }
    const history: ContextMenuItem[] = [
      { id: 'undo', label: 'Undo snapshot', icon: Undo2, enabled: !undoDisabled,
        onSelect: () => void handleUndo(), restoreFocusOnSelect: true },
      { id: 'redo', label: 'Redo snapshot', icon: Redo2, enabled: !redoDisabled,
        onSelect: () => void handleRedo(), restoreFocusOnSelect: true },
    ];
    const sections = [
      { id: 'panels', items: panels }, { id: 'chat', items: chat },
      { id: 'navigation', items: navigation }, { id: 'history', items: history },
    ].filter((section) => section.items.length).map((section) => ({
      ...section,
      items: section.items.map((item) => ({
        ...item, onSelect: () => current() ? item.onSelect() : undefined,
      })),
    }));
    showContextMenu({
      ...pointFromElement(anchor), anchor, label: 'More workspace actions', menuId: HEADER_MENU_ID,
      header: { title: breadcrumb.title, meta: breadcrumb.project ?? undefined, badges: headerBadges },
      sections, width: 254,
    });
  }

  const sessionHeader = (
    <header className="session-panel-header" data-tauri-drag-region>
      <div className="session-navigation" role="group" aria-label="Navigation history">
        <button type="button" className="icon-button topbar-action" aria-label="Go back"
          aria-keyshortcuts={shortcutAriaMap.goBack} title={['Go back', shortcuts.goBack].filter(Boolean).join(' · ')}
          disabled={!canGoBack} onClick={() => void navigateHistory('back')}>
          <ArrowLeft size={15} aria-hidden="true" />
        </button>
        <button type="button" className="icon-button topbar-action" aria-label="Go forward"
          aria-keyshortcuts={shortcutAriaMap.goForward} title={['Go forward', shortcuts.goForward].filter(Boolean).join(' · ')}
          disabled={!canGoForward} onClick={() => void navigateHistory('forward')}>
          <ArrowRight size={15} aria-hidden="true" />
        </button>
      </div>
      <nav className="session-panel-crumb" aria-label="Breadcrumb" data-tauri-drag-region>
        {breadcrumb.project !== null ? (
          <>
            <button
              type="button"
              className="workspace-crumb-project session-crumb-project"
              aria-haspopup="menu"
              aria-expanded={projectMenuOpen}
              aria-controls={projectMenuOpen ? PROJECT_MENU_ID : undefined}
              aria-label={`Switch project. Current project: ${breadcrumb.project}`}
              title={`${board.workspacePath} — switch project`}
              disabled={projectSwitchLocked}
              onClick={(event) => openProjectMenu(event.currentTarget)}
            >
              <Folder size={14} strokeWidth={1.7} aria-hidden="true" />
              <span className="workspace-crumb-project-name">{breadcrumb.project}</span>
              <ChevronsUpDown size={12} aria-hidden="true" />
            </button>
            <span className="workspace-crumb-separator" aria-hidden="true">
              /
            </span>
            <span
              className="workspace-crumb-title session-crumb-title"
              data-session-heading=""
              role="heading"
              aria-level={1}
              tabIndex={-1}
              title={breadcrumb.title}
              aria-current="page"
              data-tauri-drag-region
            >
              {breadcrumb.title}
            </span>
          </>
        ) : (
          <span className="workspace-title" data-tauri-drag-region data-session-heading=""
            role="heading" aria-level={1} tabIndex={-1}>
            {breadcrumb.title}
          </span>
        )}
        {board.activeSessionId !== null && (
          <button
            type="button"
            className="icon-button session-header-actions"
            aria-label={`Session actions for ${breadcrumb.title}`}
            aria-haspopup="menu"
            aria-expanded={sessionMenuOpenForActive}
            aria-controls={sessionMenuOpenForActive ? SESSION_MENU_ID : undefined}
            title="Session actions — rename, fork or delete"
            disabled={state.resyncing || updateBusy}
            onClick={(event) => {
              if (board.activeSessionId !== null) {
                openSessionMenu(board.activeSessionId, event.currentTarget);
              }
            }}
          >
            <MoreHorizontal size={16} strokeWidth={1.8} aria-hidden="true" />
          </button>
        )}
      </nav>
      <div className="session-panel-controls">
        {runBadge !== null && (activeWorkers ? (
          <button type="button" className="session-status session-status-info worker-activity-trigger"
            aria-label="Running, show active workers" title="Show active workers" aria-haspopup="dialog"
            onPointerEnter={workersUnavailable ? undefined : prepareWorkspaceDialogs}
            onFocus={prepareWorkspaceDialogs}
            disabled={workersUnavailable} onClick={(event) => openWorkerActivity(event.currentTarget)}>
            <Loader2 size={11} className="spin" aria-hidden="true" />{runBadge.label}
            <ChevronDown size={12} aria-hidden="true" />
          </button>
        ) : (
          <span
            className={`session-status session-status-${runBadge.tone}`}
            title={statusText || undefined}
          >
            {runBadge.spinning && <Loader2 size={11} className="spin" aria-hidden="true" />}
            {runBadge.label}
          </span>
        ))}
        {board.mode === 'explore' && (
          <Badge tone="info" title="Subagent sessions run read-only in Explore mode">
            Explore
          </Badge>
        )}
        {usageVisible && (
          <ContextMeter details={usage} open={state.usageSession !== null} onOpen={openUsage} />
        )}
        {diagnosticsCount.total > 0 && (
          <Badge
            tone={diagnosticsCount.errors > 0 ? 'warn' : 'muted'}
            title={`LSP diagnostics: ${diagnosticsCount.errors} errors, ${diagnosticsCount.warnings} warnings`}
          >
            {diagnosticsCount.total} diag
          </Badge>
        )}
        {board.warnings.length > 0 && (
          <Badge tone="warn" title={board.warnings.join('\n')}>
            {pluralize(board.warnings.length, 'warning')}
          </Badge>
        )}
        {workbenchActionsVisible && (
          <div className="session-header-actions-group" role="group" aria-label="Session actions">
            {family.rows.length > 0 && (
              <button type="button" className="icon-button topbar-action worker-picker-trigger"
                aria-label="Browse workers" aria-haspopup="dialog" aria-keyshortcuts={shortcutAriaMap.workerSessions}
                title={workerBlocked || ['Browse workers', shortcuts.workerSessions].filter(Boolean).join(' · ')}
                disabled={!!workerBlocked} onClick={(event) => browseWorkers(event.currentTarget)}>
                <GitBranch size={15} aria-hidden="true" />
              </button>
            )}
            {board.activeSessionId && workerParent === null && (
              <button type="button" className="icon-button topbar-action artifact-trigger"
                aria-label="Open chat artifacts" title="Open chat artifacts" aria-haspopup="dialog"
                disabled={artifactsDisabled}
                onClick={(event) => openArtifacts(event.currentTarget)}>
                <Library size={15} aria-hidden="true" /><span>Artifacts</span>
              </button>
            )}
            {jobs && (
              <button type="button" ref={jobsTrigger} className="icon-button topbar-action session-jobs-trigger"
                aria-label="Background jobs" title={jobs.blocked ?? 'Background jobs'} aria-haspopup="dialog"
                onPointerEnter={jobs.blocked ? undefined : prepareWorkspaceDialogs}
                onFocus={prepareWorkspaceDialogs}
                disabled={!!jobs.blocked} onClick={(event) => openSessionJobs(event.currentTarget)}>
                <Activity size={15} aria-hidden="true" /><span>Jobs</span>
              </button>
            )}
            {/* T72: one coherent dock group — a collapse/expand toggle for the
                remembered tab, then the four tab triggers (Files · Review ·
                Browser · Inspector). Active = that tab is showing; clicking it
                again closes the dock. */}
            <div className="dock-trigger-group" role="group" aria-label="Workspace dock">
              <button
                ref={dockToggleRef}
                type="button"
                className={`icon-button topbar-action dock-toggle${state.workspaceDock.open ? ' is-active' : ''}`}
                aria-label={dockToggleLabel(state.workspaceDock.open, state.workspaceDock.tab)}
                aria-pressed={state.workspaceDock.open}
                aria-expanded={state.workspaceDock.open}
                title={dockToggleLabel(state.workspaceDock.open, state.workspaceDock.tab)}
                onClick={(event) => toggleDock(event.currentTarget)}
                data-dock-toggle
              >
                <PanelRight size={15} aria-hidden="true" />
              </button>
              <button
                ref={filesButtonRef}
                type="button"
                className={`icon-button topbar-action dock-trigger${filesDockActive ? ' is-active' : ''}`}
                aria-label={dockTriggerLabel('files', filesDockActive)}
                aria-pressed={filesDockActive}
                aria-expanded={filesDockActive}
                aria-controls="dock-panel-files"
                aria-keyshortcuts={shortcutAriaMap?.toggleFiles}
                title={shortcutTitle(
                  filesDockActive ? 'Close Files tab' : 'Open Files tab — workspace tree',
                  shortcuts.files,
                )}
                onClick={(event) => toggleFilesPanel(event.currentTarget)}
                data-files-toggle
                data-dock-trigger="files"
              >
                <FolderTree size={15} aria-hidden="true" />
              </button>
              <button
                ref={reviewTriggerRef}
                type="button"
                className={`icon-button topbar-action dock-trigger review-trigger${reviewDockActive ? ' is-active' : ''}`}
                aria-label={dockTriggerLabel('review', reviewDockActive)}
                aria-pressed={reviewDockActive}
                aria-expanded={reviewDockActive}
                aria-controls="dock-panel-review"
                aria-keyshortcuts={shortcutAriaMap?.toggleReview}
                title={shortcutTitle(
                  reviewDockActive
                    ? 'Close Review tab'
                    : 'Open Review tab — changed files and diffs',
                  shortcuts.review,
                )}
                onClick={(event) => toggleReview(event.currentTarget)}
                data-dock-trigger="review"
              >
                <FileDiff size={15} aria-hidden="true" />
              </button>
              <button
                ref={browserTriggerRef}
                type="button"
                className={`icon-button topbar-action dock-trigger browser-trigger${browserDockActive ? ' is-active' : ''}`}
                aria-label={dockTriggerLabel('browser', browserDockActive)}
                aria-pressed={browserDockActive}
                aria-expanded={browserDockActive}
                aria-controls="dock-panel-browser"
                aria-keyshortcuts={shortcutAriaMap?.toggleBrowser}
                title={shortcutTitle(
                  browserDockActive
                    ? 'Close Browser tab'
                    : 'Open Browser tab — in-app web view',
                  shortcuts.browser,
                )}
                onClick={(event) => toggleBrowser(event.currentTarget)}
                data-browser-toggle
                data-dock-trigger="browser"
              >
                <Globe2 size={15} aria-hidden="true" />
              </button>
              <button
                ref={inspectorTriggerRef}
                type="button"
                className={`icon-button topbar-action dock-trigger inspector-trigger${inspectorDockActive ? ' is-active' : ''}`}
                aria-label={dockTriggerLabel('inspector', inspectorDockActive)}
                aria-pressed={inspectorDockActive}
                aria-expanded={inspectorDockActive}
                aria-controls="dock-panel-inspector"
                title={
                  inspectorDockActive
                    ? 'Close Inspector tab'
                    : hasSelectedTool
                      ? 'Open Inspector tab — latest diff ready'
                      : 'Open Inspector tab — selected tool, plan and diagnostics'
                }
                onClick={(event) => toggleInspector(event.currentTarget)}
                data-inspector-toggle
                data-dock-trigger="inspector"
              >
                <Wrench size={15} aria-hidden="true" />
                {!inspectorDockActive && hasSelectedTool && (
                  <span className="topbar-action-dot" aria-hidden="true" />
                )}
              </button>
            </div>
            <span className="topbar-action-sep" aria-hidden="true" />
            <div className="history-action-group" role="group" aria-label="Snapshot history">
              <button
                type="button"
                className="icon-button topbar-action"
                aria-label={state.undoing ? 'Undoing…' : 'Undo'}
                title={
                  state.undoing
                    ? 'Restoring the latest snapshot…'
                    : 'Undo — restore the latest file snapshot for this session'
                }
                disabled={undoDisabled}
                onClick={() => void handleUndo()}
              >
                {state.undoing ? (
                  <Loader2 size={15} className="spin" aria-hidden="true" />
                ) : (
                  <Undo2 size={15} aria-hidden="true" />
                )}
              </button>
              <button
                type="button"
                className="icon-button topbar-action"
                aria-label={state.redoing ? 'Redoing…' : 'Redo'}
                title={
                  state.redoing
                    ? 'Restoring the undone snapshot…'
                    : 'Redo — restore the most recently undone file snapshot for this session'
                }
                disabled={redoDisabled}
                onClick={() => void handleRedo()}
              >
                {state.redoing ? (
                  <Loader2 size={15} className="spin" aria-hidden="true" />
                ) : (
                  <Redo2 size={15} aria-hidden="true" />
                )}
              </button>
            </div>
            <TerminalToggleButton
              open={state.terminalOpen}
              shortcut={shortcuts.terminal}
              ariaShortcut={shortcutAriaMap?.toggleTerminal}
              onToggle={() => toggleTerminalPanel(document.querySelector('[data-terminal-toggle]'))}
            />
            <HeaderActions
              owner={state.composerOwner}
              attention={board.warnings.length > 0 || diagnosticsCount.total > 0}
              details={[...headerBadges, ...board.warnings].join('\n')}
              onOpen={openHeaderActions}
            />
          </div>
        )}
      </div>
    </header>
  );

  const loadingView = (
    <div className="content-viewport">
      <div className="view-content">
        <div className="empty-state loading-state" role="status">
          <Loader2 size={22} className="spin" aria-hidden="true" />
          <div className="empty-state-title">Opening the workbench…</div>
          <div className="empty-state-description">
            Starting the in-process Rust runtime and reading the workspace catalog.
          </div>
          <button
            type="button"
            className="button button-quiet loading-settings-link"
            onClick={handleOpenSettings}
            title="Open Settings & updates while the runtime starts"
          >
            Settings &amp; updates
          </button>
        </div>
      </div>
    </div>
  );

  const setupView = (
    <div className="content-viewport">
      <SetupView
        startupError={state.startupError}
        onReady={handleSetupReady}
        onOpenSettings={handleOpenSettings}
        onPickDirectory={pickWorkspaceDirectory}
        reconfigure={state.setupReconfigure}
        destination={state.setupDestination}
        fromProject={state.setupFromComposer ? board.workspacePath : undefined}
        onCancel={state.setupReconfigure ? cancelSetupReconfigure : undefined}
      />
    </div>
  );

  const toolOptInLocked = state.toolOptInPending || state.artifactsPending || state.formatPending ||
    runningSessionIds.length > 0 || settingsActionLocked(state);
  const openaiCurrent = state.settingsWorkspace === board.workspacePath &&
    scopedOptInMatches(state.settingsOverview, 'openai_decisions', board.workspacePath, state.requireDecisionWorkspace);
  const googleCurrent = state.settingsWorkspace === board.workspacePath &&
    scopedOptInMatches(state.settingsOverview, 'google_decisions', board.workspacePath);
  const settingsView = (
    <div className="content-viewport">
      <SettingsView
        pickerKeymap={currentKeymap}
        appVersion={state.appVersion}
        phase={state.phase}
        activeTab={state.settingsTab}
        onPopOut={isTauri() ? () => void popOutSettings() : undefined}
        popOutBlocked={settingsWindow.pending || settingsWindowLocked(state)}
        reveal={state.settingsReveal}
        onSelectTab={onSettingsTabStable}
        board={board}
        update={state.update}
        overview={state.settingsOverview}
        overviewLoading={state.settingsLoading}
        overviewError={state.settingsError}
        permissionLocked={permissionPageLocked(state)}
        requirePermissionRevision={state.requirePermissionRevision}
        projectApprovals={projectApprovals()}
        permissionPending={state.permissionPending}
        permissionError={state.permissionError}
        openCode={isTauri() ? {
          workspacePath: board.workspacePath,
          owner: state.openCodeImport,
          blocked: importBlocked(state),
          begin: beginSettingsImport,
          current: (owner) => ref.current.openCodeImport === owner,
          close: (owner) => update((s) => s.openCodeImport === owner ? { ...s, openCodeImport: null } : s),
          apply: importSettings,
        } : undefined}
        compaction={{
          overview: state.settingsWorkspace === board.workspacePath ? state.settingsOverview?.compaction : undefined,
          pending: state.compactionPending,
          loading: state.settingsLoading,
          loadFailed: !!state.settingsError,
          busy: board.busy || runningSessionIds.length > 0,
          locked: compactionLocked(state),
          onRefresh: () => void refreshSettingsOverview(),
          onSave: (expected, next) => saveCompaction(board.workspacePath, expected, next),
        }}
        titleModelPending={state.titleModelPending}
        titleModelError={state.titleModelError}
        autoResumePending={state.autoResumePending}
        formatPending={state.formatPending || state.toolOptInPending}
        onSetFormatOnEdit={handleSetFormatOnEdit}
        compatibleSkills={{
          current: state.settingsWorkspace === board.workspacePath &&
            (state.settingsOverview?.compatible_skills_workspace === undefined ||
              state.settingsOverview.compatible_skills_workspace === board.workspacePath),
          locked: scopedOptInLocked(state, 'compatible_skills'),
          pending: state.toolOptInPending,
          busy: board.busy || runningSessionIds.length > 0,
          error: state.compatibleSkillsError,
          onSet: (enabled) => void saveToolOptIn('compatible_skills', enabled, {
            workspace: board.workspacePath, overview: state.settingsOverview,
          }),
        }}
        localFeatures={{
          pending: toolOptInLocked || !board.workspacePath || !!state.settingsError,
          error: state.localFeatureError,
          onSet: (key, enabled) => void saveToolOptIn(key, enabled),
        }}
        decisionsPending={toolOptInLocked}
        openaiDecisionsCurrent={openaiCurrent}
        decisionsError={openaiCurrent ? state.decisionsError : null}
        onSetOpenaiDecisions={scopedOptInLocked(state, 'openai_decisions') ? undefined :
          (enabled) => void saveToolOptIn('openai_decisions', enabled, {
            workspace: board.workspacePath, overview: state.settingsOverview,
          })}
        googleDecisions={{
          enabled: googleCurrent ? state.settingsOverview?.google_decisions : undefined,
          blocked: googleCurrent && state.settingsOverview?.google_decisions_blocked === true,
          unsupported: !!state.settingsOverview && state.settingsOverview.google_decisions === undefined,
          locked: scopedOptInLocked(state, 'google_decisions'),
          busy: board.busy || runningSessionIds.length > 0,
          error: googleCurrent ? state.googleDecisionsError : null,
          onSet: (enabled) => void saveToolOptIn('google_decisions', enabled, {
            workspace: board.workspacePath, overview: state.settingsOverview,
          }),
        }}
        sessionControlPending={toolOptInLocked}
        sessionControlError={state.sessionControlError}
        onSetSessionControl={(enabled) => void saveToolOptIn('session_control', enabled)}
        artifactsPending={state.artifactsPending || state.toolOptInPending || runningSessionIds.length > 0 || settingsActionLocked(state)}
        artifactsError={state.artifactsError}
        onSetLocalArtifacts={handleSetLocalArtifacts}
        autoResumeError={state.autoResumeError}
        websearchProviderPending={state.websearchProviderPending}
        websearchProviderError={state.websearchProviderError}
        subagentModelPending={state.subagentModelPending}
        subagentModelError={state.subagentModelError}
        generalModelPending={state.generalModelPending}
        generalModelError={state.generalModelError}
        preferences={state.preferences}
        sidebarShortcut={shortcuts.toggleSidebar}
        onChangePreferences={updatePreferences}
        onSaveShortcuts={saveShortcuts}
        notificationsPermission={state.notificationsPermission}
        onRequestNotificationPermission={() => void requestNotificationPermission()}
        onToggleModelVisibility={handleToggleModelVisibility}
        onShowAllModels={handleShowAllModels}
        onSetProviderVisibility={handleSetProviderVisibility}
        onSetTitleModel={(model) => void handleSetTitleModel(model)}
        onSetAutoResume={(enabled) => void handleSetAutoResume(enabled)}
        onSetWebsearchProvider={(provider) => void handleSetWebsearchProvider(provider)}
        onSetSubagentModel={(model) => void handleSetSubagentModel(model)}
        onSetGeneralModel={(model) => void handleSetGeneralModel(model)}
        onSaveCustomCommand={handleSaveCustomCommand}
        onDeleteCustomCommand={handleDeleteCustomCommand}
        onSaveCustomAgent={handleSaveCustomAgent}
        onDeleteCustomAgent={handleDeleteCustomAgent}
        onSaveCustomSkill={handleSaveCustomSkill}
        onDeleteCustomSkill={handleDeleteCustomSkill}
        setupInfo={state.settingsSetup}
        setupReturn={state.setupReturn}
        setupBlocked={state.view === 'settings' && (settingsWindowLocked(state) || providerSetupBusy(state))}
        setupLoading={state.settingsSetupLoading}
        setupError={state.settingsSetupError}
        onRefreshSetup={() => void refreshSettingsSetup()}
        homeOverview={state.overview}
        projectNames={state.projectNames}
        onProjectMenu={openProjectRowContextMenu}
        homeProjectsLoading={state.overviewLoading}
        homeProjectsError={state.overviewError}
        onRefreshProjects={() => void refreshHomeOverview(true)}
        onOpenProject={handleSelectProject}
        onAddProject={() => void handleAddProjectFromSettings()}
        addingProject={state.settingsProjectAdding}
        projectError={state.settingsProjectError}
        remoteStatus={state.remoteStatus}
        remoteLoading={state.remoteLoading}
        remoteError={state.remoteError}
        remoteBusy={state.remoteBusy}
        onRefreshRemote={handleRemoteRefresh}
        onStartRemote={handleRemoteStart}
        onStopRemote={handleRemoteStop}
        onRegenerateRemotePin={handleRemoteRegeneratePin}
        onRemoteTailscaleEnable={handleRemoteTailscaleEnable}
        onRemoteTailscaleDisable={handleRemoteTailscaleDisable}
        onCheckUpdates={() => void handleCheckUpdates()}
        onInspectDiagnostics={(anchor) => openDiagnostics('inspect', anchor)}
        onRequestInstall={handleRequestInstall}
        onCancelInstall={handleCancelInstall}
        onConfirmInstall={() => void handleConfirmInstall(state.update.feed?.version ?? null)}
        onOpenWorkspace={openWorkspaceDialog}
        onOpenSetup={(action) => openProviderSetup(false, action)}
        onBack={handleOpenWorkbench}
        onRefreshOverview={() => void refreshSettingsOverview()}
        onSetPermission={(action, effect, replaceRevision) => void savePermission({
          kind: 'mode', action, effect, replaceRevision,
        })}
        onAddPermissionRule={(action, pattern, effect) => savePermission({ kind: 'add', action, pattern, effect })}
        onRemovePermissionRule={(action, pattern, effect) => savePermission({ kind: 'remove', action, pattern, effect })}
        onUpsertMcpServer={handleUpsertMcpServer}
        onDeleteMcpServer={handleDeleteMcpServer}
        onSetMcpServerEnabled={handleSetMcpServerEnabled}
        onApplyOpencodeMcpImport={handleApplyOpencodeMcpImport}
        onStartMcpOAuth={handleStartMcpOAuth}
        onSignOutMcp={handleSignOutMcp}
        onRetryMcpAuth={handleRetryMcpAuth}
        worktrees={staleWorktrees ? null : state.worktrees}
        checkoutPreference={currentRoot ? {
          mode: checkoutMode(preferredCheckout), saving: checkoutSaving, onChange: setCheckoutDefault,
        } : undefined}
        worktreesLoading={state.worktreesLoading}
        worktreesError={worktreesError}
        worktreeBusy={state.worktreeBusy}
        worktreeCreateError={state.worktreeCreateError}
        worktreeActionError={state.worktreeActionError}
        worktreeConfirmPath={state.worktreeConfirmPath}
        worktreeSwitchLocked={worktreeSwitchLocked}
        worktreeMutateLocked={worktreeMutateLocked}
        worktreeSettings={state.worktreeSettings}
        worktreeSettingsLoading={state.worktreeSettingsLoading}
        worktreeSettingsError={state.worktreeSettingsError}
        worktreeSettingsSaving={state.worktreeSettingsSaving}
        worktreeSettingsSaveError={state.worktreeSettingsSaveError}
        worktreeStartupReport={state.worktreeStartupReport}
        onRefreshWorktrees={() => void refreshWorktrees(true)}
        onOpenWorktree={handleSelectWorktree}
        onCreateWorktree={(name, base) => handleCreateWorktree(name, base, 'settings')}
        onRequestRemoveWorktree={requestRemoveWorktree}
        onCancelRemoveWorktree={cancelRemoveWorktree}
        onConfirmRemoveWorktree={(path) => void confirmRemoveWorktree(path)}
        onSaveWorktreeStartup={handleSaveWorktreeStartup}
        onDismissWorktreeStartupReport={dismissWorktreeStartupReport}
      />
    </div>
  );

  const ledgerNotices =
    board.ledgerNotices.length > 0 ? (
      <div className="ledger-notices" role="region" aria-label="Workbench notices">
        {board.ledgerNotices.map((notice) => (
          <NoticeBanner
            key={notice.id}
            kind={notice.kind}
            text={notice.text}
            dismissLabel="Dismiss notice"
            onDismiss={() =>
              update((s) => ({
                ...s,
                board: dismissLedgerNotice(s.board, notice.id),
              }))
            }
          />
        ))}
      </div>
    ) : null;

  const emptyThread = turns.length === 0 && workerParent === null;
  const recovery = state.rejected && ownsRejectedDraft(state, state.rejected) && !state.shellMode
    ? state.rejected : null;
  const restoreBlocked = recovery && !canRestoreDraft(state, recovery);
  const directReviews = state.shellMode || workerParent || state.workspaceBusy || state.navigating ||
    state.pendingDelete?.hiddenIds.includes(board.activeSessionId ?? '')
    ? [] : steerRecoveries.filter(entry => steerChatDisplayed(board, entry));
  const directReview = directReviews[0];
  const restoreSteer = directReview && canRestoreSteer(state, directReview);

  const unassigned = board.activeSessionId === null && !selectionBlocked && !state.modelPickerOpen &&
    !state.paletteOpen && !state.draft && !state.attachmentRead && !state.pendingAttachments.length &&
    !state.quotes.length && !draftAt(draftBook, board.workspacePath) ? draftBook.unassigned : undefined;
  const composerDock = (
    <div className="composer-dock">
      <div className="view-content">
        {state.workspaceAccess && (
          <button type="button" className="workspace-access-status"
            disabled={!!accessBlocked} data-auto-accept={state.workspaceAccess.enabled}
            title={state.workspaceAccess.workspace + (accessBlocked ? ' · ' + accessBlocked : '')}
            onClick={onWorkspaceAccess}>
            Workspace default · {workspaceChoiceLabel}
            {state.accessModes[activeAccessRootId ?? NEW_CHAT_ACCESS_KEY] && ' · Chat choice takes priority'}
            {!accessBlocked && <span>Change</span>}
          </button>
        )}
        {draftStorageFailed && board.activeSessionId === null && (
          <div role="status" className="draft-recovery">This draft is only available until the app closes.</div>
        )}
        {unassigned && (
          <DraftRecovery
            key={state.composerOwner}
            workspace={board.workspacePath}
            hasText={!!unassigned.text}
            queued={unassigned.queue?.length ?? 0}
            onRestore={() => recoverUnassignedDraft(board.workspacePath, state.composerOwner, unassigned)}
          />
        )}
        {activeQuestion && questionForm && (
          <QuestionDock
            key={questionForm.key}
            saved={questionForm.page}
            obscured={questionObscured(state)}
            background={activeQuestion.session_id !== board.activeSessionId &&
              (!questionForm.owner || questionForm.owner.root !== activeAccessRootId ||
                questionForm.owner.workspace !== board.workspacePath)}
            onDraft={(page) => {
              if (currentQuestionForm(activeQuestion, questionForm)) questionForm.page = page;
            }}
            pending={activeQuestion}
            pendingCount={state.questions.pending.length}
            busy={state.questions.busyId === activeQuestion.id}
            error={state.questions.error}
            submitKey={state.preferences.questionSubmitKey}
            isMac={IS_MAC_PLATFORM}
            progress={questionProgress?.request === activeQuestion ? questionProgress : undefined}
            onSubmit={(answers) => void handleQuestionReply(activeQuestion, questionForm, answers)}
            onSkip={() => void handleQuestionReply(activeQuestion, questionForm)}
            onClearError={() => {
              if (currentQuestionForm(activeQuestion, questionForm)) clearQuestionError(activeQuestion);
            }}
          />
        )}
        {workerParent !== null ? (
          <WorkerTranscript
            parent={family.parent}
            root={family.root}
            locked={queueLocked || updateBusy || !!workerBlocked}
            parentShortcut={shortcutAriaMap.parentSession}
            onOpen={openWorker}
            cancelling={board.cancelling}
            onStop={
              board.busy && runningSessionIdFor(board) === board.activeSessionId
                ? onCancelStable
                : undefined
            }
          />
        ) : (
          <>
            {checkoutOffer && !recovery && (
              <div className="composer-recovery checkout-offer" data-checkout-offer="">
                <div role="status">
                  <strong>{'create' in checkoutOffer ? 'New worktree for this chat?' : 'Use the last checkout?'}</strong>
                  <span className="muted">{'create' in checkoutOffer
                    ? 'Choose a name and base branch, or keep working here.'
                    : checkoutOffer.path}</span>
                </div>
                <button className="button" type="button" onClick={() => closeCheckoutOffer(checkoutOffer, true)}>
                  {'create' in checkoutOffer ? 'Set up' : 'Switch'}
                </button>
                <button className="icon-button" type="button" aria-label="Keep current checkout"
                  title="Keep current checkout" onClick={() => closeCheckoutOffer(checkoutOffer, false)}>
                  <X size={14} aria-hidden="true" />
                </button>
              </div>
            )}
            {directReview && (
              <details className="steer-recovery" key={'steer-' + directReview.key}
                onKeyDown={(event) => {
                  if ((event.key === 'Enter' || event.key === ' ') &&
                      (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) {
                    event.preventDefault();
                    event.stopPropagation();
                  }
                }}>
                <summary>
                  <span role="status">
                    {directReview.status === 'absent' ? 'Steer not applied' : 'Steer delivery unconfirmed'}
                  </span>
                  {' · Review' + (directReviews.length > 1 ? ' (' + directReviews.length + ')' : '')}
                </summary>
                <div className="steer-recovery-body">
                  <span className="muted">
                    {directReview.status === 'unknown' && 'Check the chat before sending again. '}
                    {directReview.restore && !restoreSteer && 'Finish the turn and clear your draft to restore. '}
                    Kept in this window only.
                  </span>
                  <pre className="steer-recovery-preview" tabIndex={0}
                    aria-label="Steer text">{directReview.delivery.prompt}</pre>
                  <div className="steer-recovery-actions">
                    {directReview.restore && (
                      <button type="button" className="button" disabled={!restoreSteer}
                        onClick={() => void resolveDirectSteer(directReview, 'restore')}>
                        <RotateCcw size={13} aria-hidden="true" /> Restore draft
                      </button>
                    )}
                    <button type="button" className="button button-quiet" aria-label="Copy steer text"
                      onClick={() => void resolveDirectSteer(directReview, 'copy')}>
                      <Copy size={13} aria-hidden="true" /> Copy
                    </button>
                    <button type="button" className="button button-quiet" aria-label="Discard saved steer"
                      onClick={() => void resolveDirectSteer(directReview, 'discard')}>Discard</button>
                  </div>
                </div>
              </details>
            )}
            {recovery && (
              <div className="composer-recovery">
                <div role="status">
                  <strong>Unsent message</strong>
                  <span className="muted">{state.fast ? 'Turn off Fast mode before restoring.' : restoreBlocked
                    ? 'Finish or clear the current draft before restoring.'
                    : 'Restore the earlier draft and its context to review before sending.'}</span>
                </div>
                <button className="button" type="button" disabled={!!restoreBlocked}
                  onClick={() => resolveRejectedDraft(recovery, true)}>
                  <RotateCcw size={13} aria-hidden="true" /> Restore
                </button>
                <button className="icon-button" type="button" aria-label="Discard unsent message"
                  title="Discard unsent message" onClick={() => resolveRejectedDraft(recovery, false)}>
                  <X size={14} aria-hidden="true" />
                </button>
              </div>
            )}
            {queueActions && (
              <QueuedFollowUps
                key={queueOwner}
                items={activeQueue}
                busy={board.busy}
                cancelling={board.cancelling}
                locked={queueLocked || !!queueEntry?.delivery}
                paused={heldQueuesRef.current.has(queueStorageKey(queueSession))}
                {...queueActions}
              />
            )}
            {state.shellMode && board.activeSessionId ? (
              <ShellComposer
                key={JSON.stringify([board.workspacePath, board.activeSessionId, board.activeSession?.created_at,
                  state.preferences.activeTabId, board.agent, activeAccessMode])}
                sessionId={board.activeSessionId}
                workspace={board.workspacePath}
                focusSignal={editorFocusSignal}
                locked={Boolean(shellModeBlocked(state)) || !workbenchInputAvailable(state)}
                denial={state.shellDenial}
                keymap={currentKeymap}
                onExit={exitShell}
              />
            ) : <Composer
              attachFileRef={attachFileRef}
              attachReferenceRef={attachReferenceRef}
              fileMentionRef={fileMentionRef}
              fileMentionOwner={state.composerOwner + '/' + state.preferences.activeTabId}
              viewport={composerViewport}
              goalIndicator={goalIndicator}
              todoIndicator={todoIndicator}
              composeTarget={composeInput.target}
              ownsDictation={primaryAvailable ? ownsPrimaryPrompt : undefined}
              promptHistory={primaryAvailable ? promptHistory : undefined}
              sessionId={board.activeSessionId}
              onShell={enterShell}
              value={state.draft}
              onChange={handleDraftChange}
              busy={board.busy}
              cancelling={board.cancelling}
              statusText={statusText}
              canSend={canSend}
              locked={state.resyncing}
              keepFocusWhileLocked={state.resyncing && state.keepPromptFocus}
              focusSignal={editorFocusSignal}
              mode={board.mode}
              agents={board.agents}
              agent={board.agent}
              onAgent={onAgentStable}
              agentPending={state.selection?.request.kind === 'agent'}
              selectionBlocked={selectionBlocked}
              selectionBusy={selectionBusy(board)}
              selectionRevision={state.selectionRevision}
              modePending={state.enablingEditing}
              onEnableEditing={showEnableEditing(board, workerParent) ? onEnableEditing : undefined}
              enableEditingDisabled={!canEnableEditing(state, workerParent)}
              cycleAgentHint={shortcuts.cycleAgent}
              accessMode={activeAccessMode}
              onAccessMode={onAccessModeStable}
              workspaceAccessLabel={workspaceChoiceLabel}
              workspaceAccessBlocked={accessBlocked}
              onWorkspaceAccess={onWorkspaceAccess}
              modelId={board.modelId}
              models={board.models}
              modelBusy={state.selection?.request.kind === 'model'}
              modelPickerOpen={state.modelPickerOpen}
              onOpenModelPicker={onOpenModelPickerStable}
              fastArmed={state.fast?.status === 'armed'}
              fastBlocked={speedBlocked}
              onToggleFast={offersFast ? toggleFast : undefined}
              historyCount={promptHistoryRef.current.length}
              historyCursor={state.historyCursor}
              historySignal={state.historyNavSignal}
              onHistoryNavigate={onHistoryNavigateStable}
              reasoningEffort={board.reasoningEffort}
              reasoningVariants={board.reasoningVariants}
              reasoningPending={state.switchingEffort !== null}
              reasoningDisabled={!!reasoningBlocked}
              reasoningOwner={JSON.stringify(displayedEffort.target)}
              onReasoningEffort={onReasoningEffortStable}
              onAttachError={onAttachErrorStable}
              attachments={state.pendingAttachments}
              onAttachmentsChange={handleAttachmentsChange}
              onBeginAttachmentRead={beginAttachmentRead}
              localContextEnabled={primaryAvailable}
              media={media}
              quotes={state.quotes}
              onQuoteComment={handleQuoteComment}
              onRevealReview={handleRevealReview}
              quoteCommentLocked={quoteCommentLocked(state, workerParent)}
              onRemoveQuote={handleRemoveQuote}
              onClearQuotes={handleClearQuotes}
              mcpPromptHint={mcpPromptHint}
              ariaShortcuts={shortcutAriaMap}
              keymap={currentKeymap}
              workspacePath={board.workspacePath}
              projectMenuOpen={projectMenuOpen}
              projectDisabled={projectSwitchLocked}
              onOpenProjectMenu={onOpenProjectMenuStable}
              worktreeLabel={worktreeControl.label}
              worktreeTitle={worktreeControl.title}
              worktreeActive={worktreeControl.active}
              worktreeMenuOpen={state.worktreeMenuAnchor !== null}
              worktreeTriggerRef={worktreeTriggerRef}
              worktreeCommandsAvailable={!draftBlocked && !pickerOpen && !state.paletteOpen}
              worktreeDisabled={worktreeSwitchLocked}
              onOpenWorktreeMenu={onOpenWorktreeMenuStable}
              commands={composerCommands}
              files={composerFiles}
              skills={composerSkills}
              sessions={sessionLinkIndex.suggestions}
              onCommand={onComposerCommandStable}
              onMenuOpen={handleComposerMenuOpen}
              onSend={onSendStable}
              onQueue={onQueueStable}
              onSteer={onSteerStable}
              onBackgroundShells={visibleShells ? () => void moveShellsToBackground(visibleShells) : undefined}
              followUpBehavior={state.preferences.followUpBehavior}
              queuedCount={activeQueue.length}
              onCancel={onCancelStable}
              showProjectRow={emptyThread}
              spellcheck={state.preferences.spellcheck}
              hiddenModelIds={state.preferences.hiddenModels}
            />}
          </>
        )}
      </div>
    </div>
  );

  // T73: compact auto-managed tab strip for Side tabs only — a slim row at the
  // top of the workbench, never in the sidebar and never while Inbox is active
  // (Top tabs keeps its TopTabsBar; Inbox hides tabs entirely). It shows from
  // the first open tab so the workbench does not jump when a second tab opens.
  const sideTabStripVisible =
    !topLayoutActive &&
    !inboxLayoutActive &&
    state.phase === 'ready' &&
    !state.setupReconfigure &&
    tabViews.length > 0;

  const workbenchView = (
    <div
      className={`workspace-body${state.workspaceDock.open ? ' with-dock' : ''}${
        state.workspaceDock.open &&
        state.workspaceDock.tab === 'review' &&
        state.workspaceDock.expanded
          ? ' with-dock-expanded'
          : ''
      }`}
    >
      <div className="content-viewport workbench-viewport">
        {sideTabStripVisible && (
          <SessionTabsStrip
            onSnoozedTabs={state.preferences.snoozedTabs.length ? showSnoozedTabs : undefined}
            onPrepareTabMove={prepareTabMove}
            onPrepareTabRename={prepareTabRename}
            numberedTabs={numberedTabs}
            tabSections={tabSectionControls}
            onSearchClosedTabs={showClosedSearch}
            hints={shortcuts}
            ariaShortcuts={shortcutAriaMap}
            tabs={tabViews}
            canReopen={canReopenClosed}
            disabled={updateBusy || state.setupReconfigure}
            onNewTab={() => void handleNewSession()}
            onSelectTab={(tabId) => {
              clearTabSelection();
              void activateTabRecord(tabId);
            }}
            onCloseTab={(tabId) => void closeTabById(tabId)}
            onDuplicateTab={duplicateActiveTab}
            onReopenTab={() => void reopenClosedTab()}
            onCloseOthers={closeOtherTabsAction}
            onCloseAll={closeAllTabsAction}
            onOpenTabMenu={openTabContextMenu}
            onStopTabTurn={(sessionId) => void handleStopSessionTurn(sessionId)}
          />
        )}
        <div
          className={`workbench-shell${emptyThread ? ' is-empty' : ''}`}
          data-timeline-width={state.preferences.timelineWidth}
          data-wrap-code={state.preferences.wrapCodeBlocks || undefined}
        >
          {board.alerts.length > 0 && (
            <div className="workbench-alerts" role="region" aria-label="Runtime alerts">
              <div className="view-content stack">
                {board.alerts.map((alert) => (
                  <NoticeBanner
                    key={alert.id}
                    kind={alert.kind}
                    text={alert.text}
                    dismissLabel="Dismiss alert"
                    onDismiss={() =>
                      update((s) => ({ ...s, board: dismissAlert(s.board, alert.id) }))
                    }
                  />
                ))}
              </div>
            </div>
          )}

          {!emptyThread && (
            <>
              {sessionHeader}
              {forkOrigin}
              <div className="workbench-scroll-wrap">
                {state.findOpen && (
                  <FindBar
                    query={state.findQuery}
                    current={state.findIndex}
                    total={state.findTotal}
                    previews={state.findPreviewRows}
                    onPick={pickFindPreview}
                    inputRef={findInputRef}
                    onQueryChange={handleFindQuery}
                    onNext={() => stepFind(1)}
                    onPrevious={() => stepFind(-1)}
                    onClose={closeFind}
                  />
                )}
                <div
                  ref={scrollerRef}
                  className="workbench-scroll"
                  onScroll={handleScroll}
                  tabIndex={0}
                  role="region"
                  aria-label="Conversation transcript"
                  aria-keyshortcuts={transcriptShortcuts(currentKeymap)}
                >
                  <div className="view-content transcript-content" ref={scrollContentRef}>
                    <div className="turns">
                      {turns.map((turn, index) => (
                        <TurnCard
                          loadedPosition={loadedLabel('Turn', index + 1, turns.length)}
                          key={state.composerOwner + ':' + (turn.renderKey ?? turn.id)}
                          turn={turn}
                          appViews={previewTurn === turn ? appViews : undefined}
                          navigationTarget={state.messageNavAnnouncement?.sessionId === board.activeSessionId &&
                            state.messageNavAnnouncement?.turnId === turn.id}
                          selectedCallId={turnSelectedCallId(turn, board.selectedToolCallId)}
                          onSelectTool={handleSelectTool}
                          onForkHere={handleForkHere}
                          onRewindHere={handleRewindHere}
                          onReviewDraft={handleReviewDraft}
                          sessionLinks={sessionLinkIndex}
                          onOpenSessionLink={handleOpenSessionLink}
                          onSessionChipMenu={handleSessionChipMenu}
                          navigation={fileNavigation}
                          foldUserMessages={state.preferences.foldUserMessages}
                          detail={transcriptDetail}
                          showSources={state.preferences.showSources}
                          revealPrompts={state.findOpen}
                          onPromptResize={handleScroll}
                          onQuote={handleAddQuote}
                          sendingImage={state.sendingTurnId === turn.id}
                        />
                      ))}
                    </div>
                    {ledgerNotices}
                  </div>
                  {state.findOpen && state.findRects.length > 0 && (
                    <div className="find-overlay" data-find-overlay aria-hidden="true">
                      {state.findRects.map((rect, index) => (
                        <span
                          key={`${rect.index}-${index}`}
                          className={`find-match${rect.index === state.findIndex ? ' is-current' : ''}`}
                          data-find-match={rect.index}
                          data-find-current={rect.index === state.findIndex ? 'true' : undefined}
                          style={{
                            left: `${rect.left}px`,
                            top: `${rect.top}px`,
                            width: `${rect.width}px`,
                            height: `${rect.height}px`,
                          }}
                        />
                      ))}
                    </div>
                  )}
                </div>

                {state.showJump && (
                  <button
                    type="button"
                    className="button jump-latest"
                    onClick={jumpToLatest}
                    aria-label="Jump to the latest message"
                  >
                    <ArrowDown size={14} aria-hidden="true" />
                    Jump to latest
                  </button>
                )}
              </div>
            </>
          )}

          {/* Keep the editor mounted when a handoff adds the first turn. */}
          <section
            className={emptyThread ? 'new-thread-stage' : 'composer-stage'}
            tabIndex={emptyThread && board.activeSessionId ? -1 : undefined}
            aria-label={emptyThread ? (board.activeSessionId && readingKeys ? breadcrumb.title : 'New thread') : undefined}
          >
            {emptyThread && state.findOpen && (
              <FindBar
                query={state.findQuery}
                current={state.findIndex}
                total={state.findTotal}
                previews={state.findPreviewRows}
                onPick={pickFindPreview}
                inputRef={findInputRef}
                onQueryChange={handleFindQuery}
                onNext={() => stepFind(1)}
                onPrevious={() => stepFind(-1)}
                onClose={closeFind}
              />
            )}
            <div className={emptyThread ? 'new-thread-inner' : undefined}>
              {emptyThread && <BrandWordmark />}
              {emptyThread && forkOrigin}
              {composerDock}
              {emptyThread && ledgerNotices !== null && (
                <div className="view-content empty-notices">{ledgerNotices}</div>
              )}
            </div>
          </section>
        </div>
      </div>

      {/* The Browser stays subscribed from launch. Other dock panels remain
          mounted after their first opening to preserve per-chat UI state. */}
      <WorkspaceDock
        chatScope={dockScope}
        open={state.workspaceDock.open}
        tab={state.workspaceDock.tab}
        expanded={state.workspaceDock.expanded}
        reviewCount={state.reviewChangedFiles}
        reviewHasFocusTarget={!!state.reviewChange || !!state.reviewFile || !!reviewCommentRequest}
        inspectorHasFocusTarget={!!state.planJump}
        inspectorReady={hasSelectedTool}
        tabTitles={{
          files: shortcutTitle('Workspace files', shortcuts.files),
          review: shortcutTitle('Review changed files and diffs', shortcuts.review),
          browser: shortcutTitle('In-app browser', shortcuts.browser),
          inspector: 'Selected tool, plan and diagnostics',
        }}
        onTabChange={handleDockTabChange}
        onClose={() => closeDock(true)}
      >
        <FilesPanel
          key={dockScope && 'files-' + dockScope}
          open={filesDockActive}
          statusScope={JSON.stringify([board.activeSessionId, board.agent])}
          prepareMention={prepareFileMention}
          workspacePath={board.workspacePath}
          activePath={state.fileViewerOpen ? state.fileViewerPath : null}
          watchTick={state.filesWatchTick}
          editors={state.openInEditors}
          revealLabel={REVEAL_LABEL}
          {...filePanelActions}
        />

        <ReviewPanel
          key={dockScope && 'review-' + dockScope}
          open={reviewDockActive}
          fileMemory={reviewFiles}
          revealComment={reviewCommentRequest}
          sessionCreatedAt={board.activeSession?.id === board.activeSessionId ? board.activeSession.created_at : null}
          prepareMention={prepareFileMention}
          keymap={currentKeymap}
          readingKeys={readingKeys}
          navigation={fileNavigation}
          sessionId={board.activeSessionId}
          workspacePath={board.workspacePath}
          refreshKey={state.reviewRefreshKey}
          change={state.reviewChange}
          fileRequest={state.reviewFile}
          onShowAll={() => update(s => s.reviewFile === state.reviewFile ? { ...s, reviewFile: undefined } : s)}
          expanded={state.workspaceDock.expanded && reviewDockActive}
          onExpandedChange={setReviewExpanded}
          onCountChange={handleReviewCountChange}
          onQuote={handleAddQuote}
          onClose={() => state.reviewFile ? returnToFiles(state.reviewFile) : closeReview()}
        />

        <BrowserPanel
          open={browserDockActive}
          active={browserActive}
          keymap={currentKeymap}
          quoteScope={panelScope}
          onQuote={quoteCommentLocked(state, workerParent) ? undefined : handleBrowserQuote}
          onClose={onCloseBrowserStable}
        />

        <Inspector
          open={inspectorDockActive}
          tool={toolSelected}
          todos={board.todos}
          todoSummary={board.todoInfo}
          revealPlan={state.planJump?.reveal}
          warnings={board.warnings}
          diagnostics={board.diagnostics}
          diagnosticActions={diagnosticActions}
        />
      </WorkspaceDock>
    </div>
  );

  const recentActivity = useMemo(() => {
    const scope = {
      overview: state.overview, sessionUi: state.sessionUi, pendingDelete: state.pendingDelete,
      tabFailures: state.tabFailures,
      board: { workspacePath: board.workspacePath, sessions: board.sessions, activeSession: board.activeSession },
    };
    const running = runningSessionIdsOf(board);
    return (rows: readonly HomeSession[]) => projectActivity(scope, rows, running, inboxWaitingSignals);
  }, [state.overview, state.sessionUi, state.pendingDelete, state.tabFailures, board.workspacePath,
    board.sessions, board.activeSession, inboxWaitingSignals]);
  const homeView = (
    <HomeView
      pickerKeymap={currentKeymap}
      recentActivity={recentActivity}
      projectNames={state.projectNames}
      overview={visibleOverview}
      loading={state.overviewLoading}
      error={state.overviewError}
      currentWorkspacePath={board.workspacePath}
      pendingSessionId={state.pendingSessionId}
      projectDisabled={
        state.resyncing ||
        state.pendingSessionId !== null ||
        updateBusy ||
        state.setupReconfigure ||
        state.phase !== 'ready'
      }
      newSessionShortcut={shortcuts.newSession}
      ariaShortcuts={shortcutAriaMap}
      searchShortcut={shortcuts.search}
      onCreateSession={onNewSessionStable}
      onImportSession={() => void handleImportSession()}
      onOpenProject={handleSelectProject}
      onOpenFolder={openWorkspaceDialog}
      onOpenSession={(sessionId) => void handleOpenSession(sessionId)}
      onBackground={openBackgroundTab}
      onSearch={handleOpenSearch}
      quickBoard={board}
      onPickTitle={(row) => void handleOpenSession(row.id, { homeResult: row })}
      onRetry={() => void refreshHomeOverview(true)}
      pinnedIds={state.sessionUi.pinned}
      archivedIds={state.sessionUi.archived}
      unreadIds={state.sessionUi.unread}
      mutedIds={state.sessionUi.muted}
      runningSessionId={runningSessionId}
      runningSessionIds={runningSessionIds}
      hiddenIds={state.sessionUi.hidden}
      pendingDeletedIds={pendingDeletedIds}
      onOpenSessionMenu={openSessionRowContextMenu}
      onProjectMenu={openProjectRowContextMenu}
    />
  );

  const searchView = (
    <SearchView
      projectNames={state.projectNames}
      sessions={visibleOverview?.sessions ?? NO_SESSIONS}
      projects={visibleOverview?.workspace_path === board.workspacePath ? visibleOverview.projects : undefined}
      historyOverview={state.overview?.workspace_path === board.workspacePath ? state.overview : undefined}
      historyBoard={board}
      onOpenMatch={(target, validQuery) => {
        const current = () => {
          const cur = ref.current;
          const stored = readSessionState();
          return cur.view === 'search' && cur.searchFocusSignal === state.searchFocusSignal &&
            cur.composerOwner === state.composerOwner && cur.preferences.activeTabId === state.preferences.activeTabId &&
            !cur.questions.pending.length && !cur.secretRequests.pending.length && !currentPermission(cur.board.permissions) &&
            !cur.sessionUi.hidden.includes(target.sessionId) && !cur.sessionUi.archived.includes(target.sessionId) &&
            !cur.pendingDelete?.hiddenIds.includes(target.sessionId) && !previousHidden.current.includes(target.sessionId) &&
            !!stored && !stored.hidden.includes(target.sessionId) && !stored.archived.includes(target.sessionId) && validQuery();
        };
        void handleOpenSession(target.sessionId, { searchMatch: { target, current } });
      }}
      onPickReference={(row, source) => {
        const cur = ref.current;
        if (cur.view !== 'search' || cur.searchFocusSignal !== state.searchFocusSignal ||
            cur.composerOwner !== state.composerOwner || cur.overview !== source) return;
        void handleOpenSession(row.id, { projectResult: { row, source } });
      }}
      hiddenEmptyIds={hiddenEmptyIds}
      initialWorkspace={state.searchInitialWorkspace}
      loading={state.overviewLoading}
      error={state.overviewError}
      initialQuery={state.searchInitialQuery}
      focusSignal={state.searchFocusSignal}
      pendingSessionId={state.pendingSessionId}
      searchShortcut={shortcuts.search}
      {...searchOverlay}
      unreadIds={state.sessionUi.unread}
      mutedIds={state.sessionUi.muted}
      runningSessionId={runningSessionId}
      runningSessionIds={runningSessionIds}
      pendingDeletedIds={pendingDeletedIds}
      onOpenSession={(sessionId) => void handleOpenSession(sessionId)}
      onBackground={openBackgroundTab}
      onUnarchive={handleUnarchiveSession}
      onUnhide={handleUnhideSession}
      onRetry={() => void refreshHomeOverview(true)}
      onOpenSessionMenu={openSessionRowContextMenu}
    />
  );

  const body =
    state.setupReconfigure
      ? setupView
      : state.view === 'settings'
      ? settingsView
      : state.phase === 'loading'
        ? loadingView
        : state.phase === 'setup'
          ? setupView
          : state.view === 'home'
            ? homeView
            : state.view === 'search'
              ? searchView
              : <AttachmentFindKeymap value={currentKeymap}>{workbenchView}</AttachmentFindKeymap>;

  return (
    <ApplicationMenu value={applicationMenu}>
      <div className={frameClass} inert={modalOpen}
        {...(showRail && sidebarPeek.enabled ? sidebarPeek.edgeEvents : {})}
      >
        {windowsCaption && (
          <div className="windows-captions-layer" data-tauri-drag-region>
            <WindowsCaptionButtons />
          </div>
        )}
        {topLayoutActive && (
          <TopTabsBar
            onSnoozedTabs={state.preferences.snoozedTabs.length ? showSnoozedTabs : undefined}
            onPrepareTabMove={prepareTabMove}
            onPrepareTabRename={prepareTabRename}
            numberedTabs={numberedTabs}
            tabSections={tabSectionControls}
            onSearchClosedTabs={showClosedSearch}
            hints={shortcuts}
            ariaShortcuts={shortcutAriaMap}
            tabs={tabViews}
            view={state.view}
            nativeTitlebar={nativeMacTitlebar}
            canReopen={canReopenClosed}
            disabled={updateBusy || state.setupReconfigure}
            onHome={handleOpenHome}
            onSearch={() => handleOpenSearch('')}
            onSettings={handleOpenSettings}
            onNewTab={() => void handleNewSession()}
            onSelectTab={(tabId) => {
              clearTabSelection();
              void activateTabRecord(tabId);
            }}
            onCloseTab={(tabId) => void closeTabById(tabId)}
            onDuplicateTab={duplicateActiveTab}
            onReopenTab={() => void reopenClosedTab()}
            onCloseOthers={closeOtherTabsAction}
            onCloseAll={closeAllTabsAction}
            onOpenTabMenu={openTabContextMenu}
            onStopTabTurn={(sessionId) => void handleStopSessionTurn(sessionId)}
          />
        )}
        {(showSidebar || sidebarPeek.visible) && (
          <Sidebar
            onClosePreview={sidebarPeek.visible ? sidebarPeek.close : undefined}
            tabSections={tabSectionControls}
            pinControls={pinControls}
            onSearchClosedTabs={showClosedSearch}
            hints={shortcuts}
            ariaShortcuts={shortcutAriaMap}
            view={state.view}
            layout={inboxLayoutActive ? 'inbox' : 'side'}
            phase={state.phase}
            sessions={visibleSessions}
            overview={state.overview}
            overviewLoading={state.overviewLoading}
            overviewError={state.overviewError}
            scope={inboxLayoutActive ? 'current' : sessionScope}
            projects={state.projects}
            projectNames={state.projectNames}
            // Existing-chat draft text is shown in Inbox only. The side
            // rail keeps its separate new-thread row and empty-session filter.
            drafts={inboxLayoutActive || board.activeSessionId === null ? draftsRef.current : undefined}
            newThreadDraft={newThreadDraftRow}
            waitingSignals={inboxWaitingSignals}
            allSessions={board.sessions}
            pinnedIds={state.sessionUi.pinned}
            archivedIds={state.sessionUi.archived}
            unreadIds={state.sessionUi.unread}
            mutedIds={state.sessionUi.muted}
            hiddenIds={sidebarHiddenIds}
            pendingDeletedIds={pendingDeletedIds}
            activeSessionId={board.activeSessionId}
            runningSessionId={runningSessionId}
            runningSessionIds={runningSessionIds}
            stoppingSessionIds={stoppingSessionIds}
            workspacePath={board.workspacePath}
            pendingSessionId={state.pendingSessionId}
            resyncing={state.resyncing}
            locked={updateBusy || state.setupReconfigure}
            appVersion={state.appVersion}
            projectMenuOpen={projectMenuOpen}
            projectDisabled={projectSwitchLocked}
            onOpenHome={onOpenHomeStable}
            onOpenSearch={onOpenSearchStable}
            onNewSession={onNewSessionStable}
            onOpenNewThreadDraft={onOpenNewThreadDraftStable}
            onSelectSession={onSelectSessionStable}
            onOpenProjectMenu={onOpenProjectMenuStable}
            onOpenSettings={onOpenSettingsStable}
            sessionMenuId={state.sessionMenu?.sessionId ?? null}
            onOpenSessionMenu={onOpenSessionMenuStable}
            onRetryOverview={onRetryOverviewStable}
            onProjectContextMenu={onProjectContextMenuStable}
            reveal={sidebarPeek.visible ? null : state.sidebarReveal}
          />
        )}
        {showRail && (
          <SidebarRail
            peek={sidebarPeek}
            activity={sidebarActivity(railMarks, tabViews, board.activeSessionId)}
            onSearchClosedTabs={showClosedSearch}
            hints={shortcuts}
            ariaShortcuts={shortcutAriaMap}
            view={state.view}
            phase={state.phase}
            locked={updateBusy || state.setupReconfigure}
            onOpenHome={onOpenHomeStable}
            onOpenSearch={onOpenSearchStable}
            onNewSession={onNewSessionStable}
            onOpenSettings={handleOpenSettings}
            onShowSidebar={() => updatePreferences({ sidebarVisible: true })}
          />
        )}

        <main className="workspace panel-shell">
          <div className="panel-drag-strip" data-tauri-drag-region aria-hidden="true" />
          {body}
          <RecordingIndicator history={diagnosticHistory} blocked={!!diagnosticsBlocked(state)}
            onReview={(anchor) => openDiagnostics('inspect', anchor, true)} />
          {state.phase === 'ready' && !state.setupReconfigure && (
            <TerminalPanel
              blocked={modalOpen || !!activeQuestion || !!activeSecretRequest || state.workspaceBusy ||
                state.pendingSessionId !== null || updateBusy}
              open={state.terminalOpen}
              visible={state.view === 'workbench'}
              workspacePath={board.workspacePath}
              chat={terminalOwner}
              pasteBlocked={modalOpen || updateBusy || !!activeQuestion || !!activeSecretRequest ||
                !workbenchInputAvailable(state)}
              shortcut={shortcuts.terminal}
              toggleChords={terminalPanelChords}
              keymap={currentKeymap}
              newTabRef={createTerminalRef}
              newTabShortcut={shortcuts.newTerminal}
              newTabAria={shortcutAriaMap?.newTerminal}
              leader={terminalLeader}
              terminalShell={state.preferences.terminalShell}
              terminalFontSize={state.preferences.terminalFontSize}
              terminalFontFamily={state.preferences.terminalFontFamily}
              terminalLineHeight={state.preferences.terminalLineHeight}
              terminalCursorStyle={state.preferences.terminalCursorStyle}
              terminalCursorBlink={state.preferences.terminalCursorBlink}
              terminalPalette={state.preferences.terminalPalette}
              onQuote={handleAddQuote}
              onOpenFile={openTerminalFile}
              onOpenWebLink={openTerminalWebLink}
              onClosePanel={onCloseTerminalPanelStable}
            />
          )}
          {state.fileViewerOpen && (
            <FileViewer
              expectedWorkspace={state.board.workspacePath}
              key={[filePositionKey, state.fileViewerLine, state.fileViewerColumn, state.fileViewerEndLine].join(':')}
              suspended={modalOpen || activeSecretRequest !== null}
              initialLine={state.fileViewerLine}
              initialColumn={state.fileViewerColumn}
              initialEndLine={state.fileViewerEndLine}
              initialHeading={state.fileViewerHeading?.file ? state.fileViewerHeading.heading : undefined}
              currentFile={currentFileLink}
              outlineSession={board.activeSession?.parent_id === null && board.activeSession.id === board.activeSessionId
                ? board.activeSession.id : undefined}
              outlinePermission={!activeSecretRequest && board.permissions.length === 1 ? permissionRequest : null}
              onOpenPreviewLink={openPreviewLink}
              onHeadingHandled={() => update((s) => s.fileViewerHeading === state.fileViewerHeading
                ? { ...s, fileViewerHeading: undefined } : s)}
              position={filePositions.current.get(filePositionKey)}
              onRemember={(position) => rememberFilePosition(filePositions.current, filePositionKey, position)}
              tabs={{
                tabs: openFiles,
                isMac: IS_MAC_PLATFORM,
                overrides: state.preferences.keymapOverrides,
                keymap: currentKeymap,
                shortcutsCurrent: () => ref.current.preferences.keymapOverrides === state.preferences.keymapOverrides &&
                  fileTabsCurrent(ref.current),
                onAction: handleFileTabAction,
                onNew: () => openQuickOpen(),
                onTabSearch: (scope, anchor) => {
                  const cur = ref.current;
                  if (anchor.isConnected && cur.fileViewerOpen && state.fileTabs === cur.fileTabs &&
                      sameFileOwner(state, cur)) openQuickOpen(scope, anchor);
                },
                onCloseFileKey: (path) => {
                  handleFileTabAction({ type: 'close', path });
                  if (!ref.current.fileViewerOpen) panelClosedAt.current = performance.now();
                },
                onCloseSessionTab: () => {
                  const cur = ref.current;
                  if (cur.fileViewerOpen && !cur.quickOpenOpen && state.fileViewerPath === cur.fileViewerPath &&
                      !editingSourceComment()) {
                    closeActiveSessionTab();
                  }
                },
              }}
              path={state.fileViewerPath}
              file={state.fileViewerFile}
              loading={state.fileViewerLoading}
              error={state.fileViewerError}
              editors={state.openInEditors}
              revealLabel={REVEAL_LABEL}
              onClose={() => closeFileViewer()}
              onRetry={retryFileViewer}
              onRefresh={refreshFileViewer}
              watchEvent={state.fileViewerWatch}
              wrapLines={state.preferences.wrapFileLines}
              onWrapLinesChange={(wrapFileLines) => updatePreferences({ wrapFileLines })}
              fileContext={workerParent !== null || state.shellMode || settingsActionLocked(state) ? undefined : {
                  shortcut: shortcuts.addFileSelection,
                  ariaShortcut: shortcutAriaMap.addFileSelection,
                  matches: (event) => resolveKeymapAction(event, keymapFor(ref.current)) === 'addFileSelection',
                  commands: {
                    shortcut: shortcuts.palette || shortcuts.searchCommands,
                    matches: (event) => {
                      const action = resolveKeymapAction(event, keymapFor(ref.current));
                      return action === 'commandPalette' || action === 'searchCommands';
                    },
                    current: () => currentFileLink() && currentFileContext() && fileTabsCurrent(ref.current) &&
                      ref.current.preferences.keymapOverrides === state.preferences.keymapOverrides,
                  },
                  comments: {
                    items: fileComments,
                    draft: sourceOwner.session === null,
                    save: changeFileComments,
                    repair: sourceOwner.session && sourceStore.repair
                      ? sourceStore.repair.bind(null, currentFileContext) : undefined,
                  },
                  onAdd: (draft) => {
                    if (!currentFileContext() ||
                        (draft.role === 'file-comment' && ref.current.sourceComments !== state.sourceComments) ||
                        !handleAddQuote(draft)) return;
                    // Adding context already signals the composer to focus.
                    // A later viewer restore can steal focus from a new edit.
                    closeFileViewer(false);
                  },
                }}
              onOpenInEditor={(path, editorId) => {
                void handleOpenInEditor(path, editorId);
              }}
              onReveal={(path) => {
                void handleRevealInFiles(path);
              }}
              onOpenFile={(next, line, heading, endLine, column) => {
                if (currentFileLink()) void loadFileViewer(next, line, undefined, { heading, endLine, column });
              }}
            />
          )}
        </main>
      </div>

      {activeQuestion !== null &&
        state.phase === 'ready' &&
        !state.setupReconfigure &&
        state.view !== 'workbench' && (
          <QuestionBanner
            pending={activeQuestion}
            busy={state.questions.busyId === activeQuestion.id}
            recovering={questionProgress?.request === activeQuestion && questionProgress.phase !== 'sending'}
            onAnswer={() =>
              update((s) => s.displayedQuestion !== activeQuestion ? s : ({
                ...s,
                view: 'workbench',
                paletteOpen: false,
                modelPickerOpen: false,
                workspaceDock: closeWorkspaceDockTabs(s.workspaceDock, [
                  'review',
                  'inspector',
                ]),
              }))
            }
          />
        )}

      {projectMenuOpen && state.projectMenuAnchor && state.phase === 'ready' && !state.setupReconfigure && (
        <ProjectMenu
          anchor={state.projectMenuAnchor}
          currentPath={board.workspacePath}
          projects={state.projects}
          projectNames={state.projectNames}
          locked={projectSwitchLocked}
          scope={inboxLayoutActive ? 'current' : sessionScope}
          onSelect={handleSelectScopeProject}
          onSelectAll={inboxLayoutActive ? undefined : handleSelectAllProjects}
          onOpenFolder={handleOpenFolderFromMenu}
          onOpenWorktrees={handleOpenWorktreesFromMenu}
          onClose={closeProjectMenu}
        />
      )}

      {state.worktreeMenuAnchor !== null &&
        state.phase === 'ready' &&
        !state.setupReconfigure &&
        state.view === 'workbench' && (
          <WorktreeMenu
            key={board.workspacePath}
            anchor={state.worktreeMenuAnchor}
            target={state.worktreeMenuTarget}
            list={staleWorktrees ? null : state.worktrees}
            loading={state.worktreesLoading}
            error={worktreesError}
            busy={state.worktreeBusy}
            createError={state.worktreeCreateError}
            switchLocked={worktreeSwitchLocked || draftPickerBlocked}
            createLocked={worktreeMutateLocked}
            settingsUnavailable={!state.worktreesLoading &&
              (!state.worktreeSettings || !!state.worktreeSettingsError || state.worktreeSettingsLoading)}
            startupConfigured={
              state.worktreeSettings !== null &&
              state.worktreeSettings.startup.trim().length > 0
            }
            onRefresh={() => void refreshWorktrees(false)}
            onOpen={(path) => {
              if (!currentWorktreePicker()) return;
              const row = ref.current.worktrees?.worktrees.find((item) => item.path === path);
              if (row && !row.is_current && !row.prunable) handleSelectWorktree(row.path);
            }}
            onRememberCurrent={preferredCheckout && !('create' in preferredCheckout) && preferredCheckout.path !== board.workspacePath &&
              !checkoutSaving ? () => {
                if (!currentWorktreePicker() || worktreeSwitchBlocked()) return;
                const intent = checkoutIntent(ref.current);
                if (!sameCheckout(intent?.expected, preferredCheckout)) return;
                closeWorktreeMenu();
                void rememberCheckout(intent, board.workspacePath, 'remember');
              } : undefined}
            onCreate={(name, base) => handleCreateWorktree(name, base, 'menu')}
            onClose={closeWorktreeMenu}
          />
        )}

      {state.workspaceOpen && (
        <WorkspaceModal
          currentPath={board.workspacePath}
          busy={state.workspaceBusy}
          error={state.workspaceError}
          onCancel={closeWorkspaceDialog}
          onSubmit={(path) => {
            void submitWorkspace(path, undefined, false, { project: true });
          }}
          onBrowse={pickWorkspaceDirectory}
        />
      )}

      {permissionRequest && !secretReview && (
        <PermissionModal
          key={sessionReview(permissionRequest) ? permissionRequest.id + ':' + state.composerOwner : permissionRequest.id}
          request={permissionRequest}
          progress={permissionProgress?.request === permissionRequest
            ? permissionProgress : automaticProgress.get(permissionRequest.id)}
          accessMode={permissionAccessMode}
          approvalBlocked={moveApprovalBlock(sessionReview(permissionRequest)?.move)}
          onceOnly={localShellRequest || permissionRoot === null}
          onAcceptAllInChat={localShellRequest || permissionRoot === null ? undefined : () => handlePermissionDecision(permissionRequest, 'accept-all')}
          onDecide={(decision) => handlePermissionDecision(permissionRequest, decision)}
        />
      )}

      {state.secretEditor && (
        <SecretEditorModal
          row={null}
          initialName={state.secretEditor.name}
          overview={state.secretEditor.overview}
          locked={!state.secretEditor.overview}
          onCancel={() => closeComposerSecret(state.secretEditor)}
          onSave={(input) => saveComposerSecret(state.secretEditor, input)}
        />
      )}

      {secretReview && activeSecretRequest && (
        <SecretRequestModal
          key={secretReview.key}
          pending={activeSecretRequest}
          owner={secretReview.owner}
          background={secretReview.owner?.root !== activeAccessRootId}
          pendingCount={state.secretRequests.pending.length}
          busy={state.secretRequests.busyId === activeSecretRequest.id || secretReview.conflicted}
          progress={secretProgress?.request === activeSecretRequest ? secretProgress
            : secretReview.conflicted ? {
              phase: checkingSecret === secretReview ? 'checking' : 'unknown',
              check: () => checkSecretConflict(secretReview),
            } : undefined}
          conflicted={secretReview.conflicted}
          skipping={secretClaim.current?.choice === 'skip'}
          stopping={!!secretReview.owner && state.stoppingSessionIds.includes(secretReview.owner.root)}
          canCancel={!!secretReview.owner && runningSessionIds.includes(secretReview.owner.root) &&
            !state.stoppingSessionIds.includes(secretReview.owner.root) && !state.resyncing}
          error={state.secretRequests.error}
          onSubmit={(value, scope) => handleSecretReply(secretReview, scope,
            () => answerSecretRequest(activeSecretRequest.id, value, scope))}
          onSkip={() => void handleSecretReply(secretReview, 'skip', () => skipSecretRequest(activeSecretRequest.id))}
          onCancelTurn={() => cancelSecretTurn(secretReview)}
          onClearError={() => clearSecretError(secretReview)}
          isMac={IS_MAC_PLATFORM}
        />
      )}

      {sessionMenuSession && state.sessionMenu && (
        <SessionMenu
          anchor={state.sessionMenu.anchor}
          point={state.sessionMenu.point}
          session={sessionMenuSession}
          pinFolder={state.preferences.interfaceLayout === 'side' && !sectionsBlocked &&
            state.sessionMenu.pinOwner?.createdAt === sessionMenuSession.created_at &&
            ownsPin(state, state.sessionMenu.pinOwner)}
          pinMove={state.sessionMenu.pinMove && !sectionsBlocked ? {
            index: state.sessionMenu.pinMove.target.index,
            count: state.sessionMenu.pinMove.target.siblings.length,
            custom: state.sessionMenu.pinMove.target.custom,
          } : undefined}
          sectionLabel={state.sessionMenu.sectionWorkspace && !sectionsBlocked &&
            tabOwners.get(sessionMenuSession.id)?.workspace === state.sessionMenu.sectionWorkspace
            ? organizeLabel(state, state.sessionMenu.sectionWorkspace) : undefined}
          isActive={board.activeSessionId === sessionMenuSession.id}
          pinned={isSessionPinned(state.sessionUi, sessionMenuSession.id)}
          archived={isSessionArchived(state.sessionUi, sessionMenuSession.id)}
          unread={isSessionUnread(state.sessionUi, sessionMenuSession.id)}
          muted={isSessionMuted(state.sessionUi, sessionMenuSession.id)}
          hidden={isSessionHidden(state.sessionUi, sessionMenuSession.id)}
          crossProject={sessionMenuCrossProject}
          backgroundTab={(state.view === 'home' || state.view === 'search') &&
            state.preferences.interfaceLayout !== 'inbox' && state.sessionMenu.anchor.matches('button.session-result-row') &&
            !state.preferences.openTabs.some((tab) => tab.sessionId === sessionMenuSession.id)}
          chatWindow={state.chatWindowOrigin?.sessionId === sessionMenuSession.id
            ? { blocked: chatWindowBlocked(state) } : undefined}
          running={sessionMenuRunning}
          stopping={sessionMenuStopping}
          onClose={(restoreFocus) => closeSessionMenu(restoreFocus, state.sessionMenu)}
          onAction={(action) => handleSessionAction(action, state.sessionMenu)}
        />
      )}

      {state.rewindTarget !== null && state.phase === 'ready' && (
        <RewindConfirmModal
          key={`${state.rewindTarget.sessionId}:${state.rewindTarget.messageId}`}
          busy={state.rewinding}
          blocked={rewindBlockedNow}
          blockedMessage={rewindBlockedMessage}
          error={state.rewindError}
          onCancel={closeRewindModal}
          onConfirm={() => void confirmRewind()}
        />
      )}

      {state.moveTarget !== null && state.phase === 'ready' && (
        <MoveSessionModal
          key={state.moveTarget.sessionId}
          sessionTitle={state.moveTarget.title}
          proposal={state.moveTarget.proposal}
          workspacePath={moveSessionWorkspacePath}
          running={moveTargetRunning}
          busy={state.moving}
          error={state.moveError}
          loadTargets={() => listMoveTargets(state.moveTarget?.sessionId ?? '')}
          sessionId={state.moveTarget.sessionId}
          prepare={prepareSessionMove}
          discard={discardSessionMove}
          onCancel={closeMoveDialog}
          onConfirm={confirmMoveSession}
        />
      )}

      {state.deleteTarget !== null && state.phase === 'ready' && (
        <DeleteSessionModal
          key={state.deleteTarget.id}
          title={state.deleteTarget.title}
          isActive={state.deleteTarget.review.members.some((entry) => entry.id === board.activeSessionId)}
          remainingCount={deleteRemainingCount}
          workerCount={state.deleteTarget.review.members.length - 1}
          ready={state.deleteTarget.reviewId !== null}
          busy={state.deleting}
          error={state.deleteError}
          onCancel={closeDeleteModal}
          onConfirm={() => void confirmDeleteSession()}
        />
      )}

      {state.quickOpenOpen && state.phase === 'ready' && !state.setupReconfigure && (
        <QuickOpen
          tabs={openFiles}
          canCopyPath={() => state.quickOpenWatchTick === ref.current.quickOpenWatchTick && quickOpenCurrent()}
          initialScope={state.quickOpenScope}
          recentFiles={recentFiles}
          matchesReopen={(event) => resolveKeymapAction(event, keymapFor(ref.current)) === 'reopenClosedTab'}
          reopenPath={openFiles.closed[0]}
          onReopen={() => {
            if (openFiles.closed[0]) handleQuickOpenChoose({ path: openFiles.closed[0] }, undefined, 'closed');
          }}
          watchTick={state.quickOpenWatchTick}
          onDismiss={() => closeQuickOpen(true)}
          onChoose={handleQuickOpenChoose}
          editors={state.openInEditors}
          revealLabel={REVEAL_LABEL}
          onOpenInEditor={(path, editorId) => {
            if (quickOpenCurrent()) void handleOpenInEditor(path, editorId);
          }}
          onReveal={(path) => {
            if (quickOpenCurrent()) void handleRevealInFiles(path);
          }}
        />
      )}

      <TurnActivity
        owner={state.preferences.screenReader !== 'off' && state.view === 'workbench' &&
          !modalOpen && !workerParent && !state.workspaceBusy && board.activeSessionId &&
          (!board.busy || runningSessionIdFor(board) === board.activeSessionId)
          ? JSON.stringify([board.workspacePath, board.activeSessionId]) : null}
        running={board.busy}
        stopping={board.cancelling}
        retry={!!board.retryStatus}
        status={statusText}
        result={turns.at(-1)?.status}
      />
      <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {state.view === 'workbench' && state.messageNavAnnouncement?.sessionId === board.activeSessionId
          ? state.messageNavAnnouncement?.text : null}
      </span>
      {showMcpPicker && (
        <McpPicker
          servers={state.settingsOverview?.mcp_servers ?? []}
          loading={state.settingsLoading}
          failed={state.settingsError !== null}
          locked={board.busy || runningSessionIds.length > 0 || navigationLocked(state)}
          onToggle={handleSetMcpServerEnabled}
          onDismiss={() => closeMcpPicker()}
          onManage={() => closeMcpPicker(true)}
        />
      )}
      {state.snoozeDialog && (
        <TabSnoozeDialog
          full={state.preferences.openTabs.length >= HARD_MAX_OPEN_TABS}
          target={state.snoozeDialog.target && {
            title: tabDetailsFor(state.snoozeDialog.target.tab.sessionId, board.activeSession).title,
            active: state.snoozeDialog.target.active,
            last: !state.snoozeDialog.target.next,
          }}
          rows={state.preferences.snoozedTabs.map((tab) => {
            const owner = closedOwner(state, tab.sessionId);
            const known = owner && owner.createdAt === tab.createdAt &&
              state.closedWorkspaceIds.get(owner.workspace) === tab.workspaceId;
            return { tab, title: known ? tabDetailsFor(tab.sessionId, board.activeSession).title : 'Saved chat' };
          })}
          onDismiss={() => dismissSnooze(state.snoozeDialog)}
          onChoose={(choice) => chooseSnooze(state.snoozeDialog, choice)}
        />
      )}
      {state.projectNameTarget && (
        <ProjectNameDialog target={state.projectNameTarget}
          onApply={(name) => finishProjectName(state.projectNameTarget, true, name)}
          onCancel={() => finishProjectName(state.projectNameTarget, false)} />
      )}
      {state.pinFolderDialog && (
        <PinFolderDialog target={state.pinFolderDialog} owners={pinControls?.owners}
          onCancel={() => finishPinDialog(state.pinFolderDialog)}
          onApply={(change) => finishPinDialog(state.pinFolderDialog, change)} />
      )}
      {state.tabSectionDialog && (
        <TabSectionDialog
          target={state.tabSectionDialog}
          onCancel={() => finishTabSectionDialog(state.tabSectionDialog)}
          onApply={(edit) => finishTabSectionDialog(state.tabSectionDialog, edit)}
        />
      )}
      {state.workspaceAccessDialog && (
        <WorkspaceAccessDialog
          target={state.workspaceAccessDialog}
          onCancel={() => finishWorkspaceAccess(state.workspaceAccessDialog)}
          onApply={(choice, confirmed) => finishWorkspaceAccess(state.workspaceAccessDialog, choice, confirmed)}
        />
      )}
      {state.fast?.status === 'confirming' && (
        <FastModeDialog
          target={state.fast.target}
          onCancel={() => finishFastChoice(state.fast, false)}
          onConfirm={() => finishFastChoice(state.fast, true)}
        />
      )}
      {goalEntry && (
        <GoalDialog session={goalEntry} busy={board.busy} blocked={goalChangeBlocked(state)}
          current={() => ref.current.goalSession === goalEntry}
          canReview={() => canReviewGoal(goalEntry)}
          onEdit={(objective) => {
            if (ref.current.goalSession !== goalEntry) return;
            goalDrafts.current.set(JSON.stringify(goalEntry.target), { command: goalEntry.command, objective });
          }}
          onApprove={(approval, preview) => launchGoal(goalEntry, approval, preview)}
          onClose={(completed) => finishGoal(goalEntry, completed)} />
      )}
      {state.sideQuestion && (
        <SideQuestionDialog session={state.sideQuestion}
          current={() => ref.current.sideQuestion === state.sideQuestion}
          onClose={dismissSideQuestion} />
      )}
      {state.workspaceStats && (
        <WorkspaceStatsDialog target={state.workspaceStats.target}
          current={() => ref.current.workspaceStats === state.workspaceStats}
          onClose={dismissWorkspaceStats} />
      )}
      {state.usageSession && (
        <UsageDialog details={usage} onClose={closeUsage}
          entries={board.contextHistory.entries} turns={board.turns} onJump={jumpFromUsage}
          onWorkspace={statsBlocked(state) ? undefined : () => showWorkspaceStats(usageFocus.current)}
          onCompact={usage.used !== null && board.activeSession?.parent_id === null &&
            !board.busy && !state.compacting ? compactFromUsage : undefined}
        />
      )}
      {state.diagnostics && (
        <DiagnosticsDialog
          {...state.diagnostics}
          onRefresh={snapshotDiagnostics}
          provider={isTauri() ? { owner: state.diagnostics, read: inspectProvider } : undefined}
          recording={{
            history: diagnosticHistory,
            onRecord: (resume) => {
              const cur = ref.current;
              if (!cur.diagnostics || cur.diagnostics !== state.diagnostics || cur.secretEditor ||
                  cur.permissionPending || diagnosticsBlocked(cur)) return;
              if (resume) diagnosticHistory.resume(snapshotDiagnostics);
              else diagnosticHistory.start(snapshotDiagnostics);
            },
          }}
          onClose={closeDiagnostics}
        />
      )}
      {state.workerActivity && (
        <WorkerActivityDialog key={state.workerActivity.revision}
          owner={state.workerActivity.owner} syncing={state.resyncing}
          current={() => ref.current.workerActivity === state.workerActivity && !ref.current.resyncing}
          onClose={closeWorkerActivity} />
      )}
      {state.sessionJobs && !permissionRequest && (
        <SessionJobsDialog review={state.sessionJobs} onClose={closeSessionJobs} onChoose={chooseSessionJob} />
      )}
      {state.artifactLibrary && (
        <ArtifactLibrary
          {...state.artifactLibrary}
          enabled={state.settingsOverview?.local_artifacts}
          onClose={closeArtifacts}
          onPreferences={() => {
            closeArtifacts();
            openSettingsView('preferences', { tab: 'preferences', group: 'Preferences', label: 'Local artifacts' });
          }}
        />
      )}
      {messageNavOpen && (
        <MessageNav
          key={state.messageNavSession}
          pickerKeymap={currentKeymap}
          rows={promptRows(turns)}
          onDismiss={() => closeMessageNav()}
          onPick={closeMessageNav}
        />
      )}
      {state.paletteOpen && state.phase === 'ready' && !state.setupReconfigure && (
        <CommandPalette
          key={state.paletteMode + ':' + board.workspacePath}
          pickerKeymap={currentKeymap}
          workspacePath={board.workspacePath}
          recentFiles={recentFiles}
          settingsBlocked={settingsActionLocked(state) ? 'Another action is in progress' : undefined}
          onOpenSetting={revealPaletteSetting}
          mode={state.paletteMode}
          watchTick={state.paletteWatchTick}
          commands={paletteCommandList}
          sessions={closedHistory?.sessions ?? paletteSessions.visible}
          workers={family.rows}
          workerBlocked={workerBlocked}
          onOpenWorker={openWorker}
          closedSearch={closedHistory?.scope}
          onOpenHistory={pickHistory}
          archived={paletteSessions.archived}
          projects={paletteProjects}
          projectBlocked={board.busy ? 'Finish the current turn' : navigationLocked(state) ? 'Workspace in use' : undefined}
          inventory={paletteInventory}
          onRefreshProjects={() => void refreshHomeOverview(true)}
          archiveBlocked={state.pendingDelete ? 'Finish or undo the pending deletion first.'
            : state.questions.pending.length || state.secretRequests.pending.length || state.permissionPending
              ? 'Answer the pending request first.' : undefined}
          onPickArchived={(row, source) => {
            const cur = ref.current;
            if (!cur.paletteOpen || cur.paletteMode !== 'quick' || cur.composerOwner !== state.composerOwner ||
                cur.overview !== source || navigationLocked(cur) || cur.board.busy || cur.pendingDelete ||
                cur.questions.pending.length || cur.secretRequests.pending.length || cur.permissionPending) return;
            closePalette(false);
            void handleOpenSession(row.id, { projectResult: { row, source }, restoreArchived: true });
          }}
          onPickProjectChat={(row, source) => {
            const cur = ref.current;
            if (!cur.paletteOpen || cur.paletteMode !== state.paletteMode || cur.composerOwner !== state.composerOwner ||
                cur.overview !== source || navigationLocked(cur) || cur.board.busy) return;
            closePalette(false);
            void handleOpenSession(row.id, { projectResult: { row, source } });
          }}
          onOpenProject={(path) => {
            // open_workspace cancels the displayed turn. A search must never do this.
            const cur = ref.current;
            if (cur.board.busy || navigationLocked(cur)) return;
            closePalette(false);
            if (sameProjectPath(path, cur.board.workspacePath)) void handleNewSession();
            else handleSelectProject(path);
          }}
          pinnedIds={state.sessionUi.pinned}
          onDismiss={() => closePalette(true)}
          onCommand={runPaletteCommand}
          onOpenFile={handlePaletteOpenFile}
          onOpenSession={(sessionId) => {
            closePalette(false);
            void handleOpenSession(sessionId, { restoreArchived: state.paletteMode === 'archived' });
          }}
        />
      )}

      {state.importing?.review && (
        <OpenCodeImportDialog review={state.importing.review}
          project={state.projectNames.get(board.workspacePath) ?? workspaceBasename(board.workspacePath)}
          pending={!!state.importing.committing}
          onCancel={() => { if (state.importing && !state.importing.committing) finishImport(state.importing); }}
          onConfirm={() => { if (state.importing) confirmSessionImport(state.importing); }} />
      )}

      {state.modelPickerOpen && state.phase === 'ready' && !state.setupReconfigure && (
        <ModelPickerDialog
          key={state.selectionRevision}
          restore={state.modelPickerRestore}
          setup={isTauri() ? {
            target: effortOwner(board).target, busy: providerSetupBusy(state),
            current: currentModelSetup, commit: commitModelSetup,
          } : undefined}
          pickerKeymap={currentKeymap}
          readingKeys={readingKeys}
          models={board.models}
          currentEffort={board.reasoningEffort}
          staged={state.pendingAttachments.length && !media.command ? staged : undefined}
          presets={workerParent === null ? {
            choices: presetChoices,
            currentLabel: currentProfile ? presetLabel(currentProfile) : 'Choose an available model first.',
            canSave: currentProfile !== null && !navigationLocked(state),
            shortcut: presetShortcut,
            save: saveModelPreset,
            remove: (slot) => updatePreferences({
              modelPresets: changePreset(ref.current.preferences.modelPresets, slot, null),
            }),
            apply: applyModelPreset,
          } : undefined}
          currentModelId={board.modelId}
          favouriteIds={state.preferences.favouriteModels}
          recentModels={recentModels}
          onClearRecent={() => {
            if (!ref.current.modelPickerOpen) return;
            if (!clearRecentModels()) pushToast('warning', 'Could not clear recent models on this device.');
            setRecentModels([]);
          }}
          hiddenModelIds={state.preferences.hiddenModels}
          onSelect={handleModelPickerSelect}
          onToggleFavourite={handleToggleFavouriteModel}
          onManageModels={handleModelPickerManage}
          onConnectProvider={handleModelPickerConnect}
          onDismiss={() => closeModelPicker(true)}
        />
      )}

      {state.renameOpen && state.renameTarget && (
        <RenameSessionModal
          key={board.activeSessionId ?? 'no-session'}
          suggestion={state.renameSuggest ? state.renameTarget : null}
          currentTitle={state.renameTarget.title}
          busy={state.renameBusy}
          error={state.renameError}
          onCancel={() => closeRename(state.renameTarget)}
          onSubmit={(title) => submitRename(title, state.renameTarget)}
        />
      )}

      <QuoteSelectionPopover
        onQuote={handleAddQuote}
        enabled={
          state.phase === 'ready' &&
          state.view === 'workbench' &&
          !state.setupReconfigure &&
          !modalOpen
        }
      />

      <ContextMenuHost
        onOpen={() => {
          revokeJobCopy();
          // Single global menu: a generic right-click closes the App-owned
          // session/project menus (the SessionMenu pointer menu is App-owned
          // and already exclusive with the host through hideContextMenu()).
          if (ref.current.sessionMenu !== null) closeSessionMenu(false);
          if (ref.current.projectMenuAnchor !== null) closeProjectMenu();
          if (ref.current.worktreeMenuAnchor !== null) closeWorktreeMenu();
        }}
      />

      {!modalOpen && navigationKeys.hint}
      <div
        className="toast-stack"
        aria-live="polite"
        ref={toastStackRef}
        inert={modalOpen}
        onMouseDown={(event) => {
          // Let buttons receive the click while preserving the active draft selection.
          if (event.button === 0 && event.target instanceof Element && event.target.closest('button') &&
            document.activeElement?.closest('.composer-dock')) event.preventDefault();
        }}
      >
        {state.toasts.map((toast) => {
          const Icon = TOAST_ICONS[toast.kind];
          return (
            <div
              key={toast.id}
              className={`toast toast-${toast.kind}`}
              role={toast.kind === 'error' ? 'alert' : 'status'}
            >
              <Icon size={15} aria-hidden="true" />
              <span className="toast-text">{toast.text}</span>
              {toast.action && (
                <button
                  type="button"
                  className="toast-action"
                  data-archive-action={toast.action.archive || undefined}
                  data-terminal-link={toast.action.terminalLink ? toast.id : undefined}
                  aria-label={toast.action.ariaLabel ?? toast.action.label}
                  disabled={toast.action.archive ? archiveBlocked(state)
                    : toast.action.windowUndo && (state.paletteOpen || !!windowActionBlocked(state))}
                  onMouseDown={toast.action.terminalLink ? event => event.preventDefault() : undefined}
                  onFocus={toast.action.terminalLink ? event => {
                    if (event.relatedTarget !== toast.action?.terminalLink?.anchor) dismissToast(toast.id);
                  } : undefined}
                  onBlur={toast.action.terminalLink ? () => dismissToast(toast.id) : undefined}
                  onKeyDown={toast.action.terminalLink ? event => {
                    if ((event.key === 'Enter' || event.key === ' ') &&
                        (event.repeat || event.nativeEvent.isComposing)) event.preventDefault();
                  } : undefined}
                  onClick={toast.action.terminalLink ? event => {
                    if (event.isTrusted && event.button === 0) toast.action?.onClick();
                  } : toast.action.onClick}
                >
                  {toast.action.label}
                </button>
              )}
              <button
                type="button"
                className="icon-button toast-close"
                aria-label="Dismiss"
                onClick={() => dismissToast(toast.id)}
              >
                <X size={14} aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </div>
    </ApplicationMenu>
  );
}

export default App;
