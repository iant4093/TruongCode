// Pure model for the app-wide Command palette (T5.2): the everyday OpenCode
// commands, context-dependent disabled states, cross-project session search
// ("Recent sessions"), workspace file search (T69 "Files") and
// keyboard-navigation helpers (wrap + skip disabled). No React/DOM/Tauri here
// so filtering/order/selection are unit-testable and shared by
// `CommandPalette.tsx` and `App.tsx`.

import type { HomeSession, WorkspaceFileMatch } from '../contract';
import { foldSearchText, literalAccents } from './textSearch';
import { quickMessageKey } from './quickSwitch';
import type { QuickMessage } from './quickSwitchMessages';
import type { EffectiveKeymap, KeyEventLike } from './keymap';
import { pickerStep } from './pickerNavigation';
import type { WorkerChoice, WorkerFamily } from './workerTranscript';
import { sessionDescendants } from './sessionTree';
import { closedSearchRows, type ClosedSearch, type ClosedHit } from './closedTabs';
import { homeSessionProject, homeSessionTitle, sortHomeSessions } from './home';
import { matchSessionTitles, parseSessionReference, referenceFirst, referenceMatch, type ReferenceInventory } from './sessionReference';
import { parseSessionMention } from './sessionMentions';
import { orderPinnedFirst } from './sessionState';
import type { SidebarProject } from './sidebarProjects';
import { projectPathNeedle, projectRoot } from './projectQuery';
import type { ShortcutHints } from './view';
import type { ModelPresetChoice, PresetCommand } from './modelPresets';
import { paletteSettings, type SettingHit } from './settingsSearch';

/** Maximum number of recent-session rows shown in the palette (per query). */
export const PALETTE_SESSION_LIMIT = 8;
/**
 * T69: maximum number of workspace-file rows shown in the palette's Files
 * section. The host fuzzy-ranks `search_workspace_files`; the palette keeps
 * only the top matches (the full list stays in Quick Open).
 */
export const PALETTE_FILE_LIMIT = 8;
/** T69: debounce before the palette asks the host for workspace file matches. */
export const PALETTE_FILE_DEBOUNCE_MS = 150;

export type PaletteMode = 'all' | 'commands' | 'quick' | 'sessions' | 'projects' | 'archived' | 'closed' | 'workers';

export const PALETTE_PROJECT_LIMIT = 5;

export type PaletteCommandId =
  | 'new-session'
  | 'resume-previous-chat'
  | 'home'
  | 'search-sessions'
  | 'find-in-session'
  | 'add-file-selection'
  | 'open-file'
  | 'toggle-files'
  | 'toggle-dock'
  | 'panel-chat-only'
  | 'panel-split'
  | 'panel-full'
  | 'panel-overlay'
  | 'expand-review'
  | 'worker-sessions'
  | 'worker-parent'
  | 'worker-root'
  | 'worker-previous'
  | 'worker-next'
  | 'previous-session'
  | 'next-session'
  | 'previous-unseen'
  | 'next-unseen'
  | 'jump-message'
  | 'search-queue'
  | 'previous-message'
  | 'next-message'
  | 'first-user-message'
  | 'last-user-message'
  | 'open-project'
  | 'settings'
  | 'settings-window'
  | 'new-chat-window'
  | 'chat-window'
  | 'reopen-window'
  | 'rename-session'
  | 'generate-title'
  | 'export-session'
  | 'save-session-export'
  | 'save-session-markdown'
  | 'save-session-opencode'
  | 'import-session'
  | 'import-opencode'
  | 'import-opencode-files'
  | 'fork-session'
  | 'fork-prompt'
  | 'delete-session'
  | 'undo-turn'
  | 'undo-turn-keep-files'
  | 'redo-turn'
  | 'undo'
  | 'redo'
  | 'toggle-inspector'
  | 'review'
  | 'browser'
  | 'toggle-terminal'
  | 'new-terminal'
  | 'compact'
  | 'reload-workspace'
  | 'open-model'
  | 'cycle-variant'
  | 'fast-mode'
  | 'cycle-speed'
  | 'go-back'
  | 'go-forward'
  | 'manage-mcp'
  | 'manage-providers'
  | PresetCommand
  | 'prompt-mode-toggle'
  | 'prompt-mode-shell'
  | 'prompt-mode-normal'
  | 'focus-composer'
  | 'search-commands'
  | 'select-project'
  | 'select-draft-workspace'
  | 'cycle-draft-workspace'
  | 'choose-draft-branch'
  | 'open-folder'
  | 'open-home'
  | 'archived-sessions'
  | 'copy-session-id'
  | 'copy-project'
  | 'archive-session'
  | 'unarchive-session'
  | 'move-session'
  | 'toggle-sidebar'
  | 'previous-tab'
  | 'next-tab'
  | 'close-session-tab'
  | 'reopen-tab'
  | 'search-closed-tabs'
  | 'snoozed-tabs'
  | 'undo-tab-section'
  | 'redo-tab-section'
  | 'zoom-in'
  | 'zoom-out'
  | 'zoom-reset'
  | 'cycle-text-rendering'
  | 'open-artifacts'
  | 'inspect-diagnostics'
  | 'save-diagnostics'
  | 'export-logs'
  | 'open-diagnostics'
  | 'cycle-agent'
  | 'reverse-cycle-agent'
  | 'attach-file'
  | 'attach-reference'
  | 'stop-prompt'
  | 'background-shells'
  | 'side-question'
  | 'show-working-plan'
  | 'manage-goal'
  | 'clear-goal'
  | 'pause-goal'
  | 'resume-goal'
  | 'view-context-usage'
  | 'toggle-compaction'
  | 'collapse-group'
  | 'workspace-stats'
  | 'session-jobs'
  | 'manage-secrets'
  | 'workspace-auto-accept'
  | 'toggle-auto-accept';

export interface PaletteCommand {
  id: PaletteCommandId;
  /** Primary row label (dynamic for toggle-inspector). */
  label: string;
  /** One-line explanation used for search + the row tooltip. */
  description: string;
  /** Extra search terms (synonyms, related nouns). */
  keywords: string[];
  /** Platform shortcut hint shown at the right edge, when one exists. */
  shortcut?: string;
  /** Context-dependent commands stay visible but cannot be invoked. */
  disabled?: boolean;
  /** Why the command is disabled (tooltip + accessible description). */
  disabledReason?: string;
}

export interface PaletteCommandInput {
  hints: ShortcutHints;
  /** True when the workspace has an active session to act on. */
  hasSession: boolean;
  canResumePreviousChat?: boolean;
  canNavigateMessages?: boolean;
  promptNavigation?: { blocked?: string; previous: boolean; next: boolean; latest: boolean; moved?: boolean };
  canGoBack?: boolean;
  modelPresets?: readonly ModelPresetChoice[];
  canGoForward?: boolean;
  settingsLocked?: boolean;
  reloadWorkspace?: { blocked?: string };
  settingsWindow?: { blocked: boolean; shortcut?: string };
  homeFolder?: { blocked?: string; shortcut?: string };
  chatWindow?: { blocked?: string; reopenBlocked?: string; newBlocked?: string; newShortcut?: string };
  openCodeExport?: { blocked?: string };
  textRenderingBlocked?: string;
  artifactsBlocked?: string;
  diagnosticsBlocked?: string;
  diagnosticsFiles?: boolean;
  fast?: { armed: boolean; blocked?: string };
  archived?: boolean;
  worker?: boolean;
  family?: WorkerFamily;
  workerBlocked?: string;
  autoAccept?: boolean;
  workspaceAccess?: { label: string; blocked?: string };
  hasProject?: boolean;
  draftWorktree?: { workspace: string; branch: string; cycle?: string; blocked?: string };
  hasActiveTab?: boolean;
  closeSessionBlocked?: string;
  importBlocked?: string;
  forkBlocked?: string;
  forkPrompt?: { blocked?: string };
  hasOtherTabs?: boolean;
  canReopenTab?: boolean;
  snoozedCount?: number;
  turnHistory?: { undoBlocked?: string; redoBlocked?: string; keepFiles?: boolean; redoMessages?: boolean };
  sectionHistory?: { undo: boolean; redo: boolean };
  closedSearchShortcut?: string;
  canCycleAgent?: boolean;
  canToggleSidebar?: boolean;
  dockBlocked?: string;
  panelLayouts?: {
    chatOnly: string;
    split: string;
    hideBlocked?: string;
    full?: { active: boolean; shortcut: string };
    overlay?: { shown: boolean; shortcut: string };
  };
  reviewExpansion?: { expanded: boolean; shortcut?: string };
  canAttachFile?: boolean;
  reference?: { blocked?: string; shortcut?: string };
  canBackgroundShells?: boolean;
  backgroundShortcut?: boolean;
  sideQuestion?: { blocked?: string };
  workingPlan?: { blocked?: string };
  goal?: {
    blocked?: string;
    changeBlocked?: string;
    status?: 'running' | 'paused' | 'complete';
  };
  contextUsage?: { blocked?: string };
  compaction?: { open?: boolean; blocked?: string };
  pinnedTools?: { blocked?: string };
  queue?: { blocked?: string };
  workspaceStats?: { blocked?: string };
  sessionJobs?: { blocked?: string };
  cancelling?: boolean;
  titleGenerationBlocked?: string;
  shellMode?: boolean;
  promptModeBlocked?: string;
  /** True while a turn is running. */
  busy: boolean;
  inspectorOpen: boolean;
  /** True when alt+up / alt+down has a target session. */
  canPrevious: boolean;
  canNext: boolean;
  /** T66: true when at least one unread/waiting session is unseen. */
  canUnseen: boolean;
  /** True when the active model exposes more than Default (mod+shift+d has a target). */
  canCycleVariant: boolean;
  variantBlocked?: string;
  agentBlocked?: string;
  modelBlocked?: string;
}

/**
 * Build the everyday command list in fixed display order. Commands that do
 * not apply are kept visible but disabled with a reason, so the list does not
 * jump around and keyboard navigation can skip them.
 */
export function paletteCommands(input: PaletteCommandInput): PaletteCommand[] {
  const { hints, hasSession, busy, inspectorOpen, canPrevious, canNext, canUnseen, canCycleVariant } =
    input;
  const noSession = hasSession ? undefined : 'No active session';
  const messages = noSession ?? input.promptNavigation?.blocked ??
    (input.canNavigateMessages === false ? 'No visible user messages' : undefined);
  const relative = messages ?? (input.promptNavigation?.moved ? 'Reopen commands after scrolling' : undefined);
  const previousPrompt = relative ?? (input.promptNavigation?.previous === false ? 'No earlier user message' : undefined);
  const nextPrompt = relative ?? (input.promptNavigation?.next === false ? 'Already at the latest message' : undefined);
  const primaryOnly = noSession ?? (input.worker ? 'Open a primary chat' : undefined);
  const queueBlocked = primaryOnly ?? input.queue?.blocked;
  const busyReason = busy ? 'Unavailable while a turn is running' : undefined;
  const openCodeExportBlocked = primaryOnly ?? busyReason ?? input.openCodeExport?.blocked;
  const reloadBlocked = input.reloadWorkspace?.blocked ?? busyReason ??
    (input.worker ? 'Open a primary chat' : input.settingsLocked ? 'Another action is in progress' : undefined);
  const undoTurnBlocked = primaryOnly ?? busyReason ?? input.turnHistory?.undoBlocked;
  const redoTurnBlocked = primaryOnly ?? busyReason ?? input.turnHistory?.redoBlocked;
  const importBlocked = busyReason ?? input.importBlocked;
  const titleBlocked = noSession ?? busyReason ?? input.titleGenerationBlocked;
  const speedBlocked = input.worker ? 'Open a primary chat' : busyReason ??
    (input.fast ? input.fast.blocked : 'This model does not offer Fast mode');
  const promptBlocked = input.promptModeBlocked ?? (input.shellMode ? undefined : noSession ?? busyReason);
  const commands: PaletteCommand[] = [
    {
      id: 'new-session',
      label: 'New session',
      description: 'Start a fresh thread',
      keywords: ['new', 'create', 'thread', 'start'],
      shortcut: hints.newSession,
    },
    ...(input.canResumePreviousChat && !input.hasSession ? [{
      id: 'resume-previous-chat' as const,
      label: 'Resume previous chat',
      description: 'Return to the last active tab in this workspace',
      keywords: ['restore', 'reopen', 'continue', 'session', 'last tab'],
    }] : []),
    {
      id: 'home',
      label: 'Home',
      description: 'Projects and recent sessions',
      keywords: ['overview', 'projects', 'dashboard'],
      shortcut: hints.home,
    },
    {
      id: 'search-sessions',
      label: 'Search sessions',
      description: 'Search session titles',
      keywords: ['find', 'filter', 'global'],
      shortcut: hints.search,
    },
    {
      id: 'find-in-session',
      label: 'Find in session',
      description: 'Find in transcript',
      keywords: ['find', 'search', 'transcript', 'match', 'highlight', 'ctrl+f'],
      shortcut: hints.find,
    },
    {
      id: 'open-file',
      label: 'Open file…',
      description: 'Quick open a file',
      keywords: ['quick', 'open', 'file', 'workspace', 'view', 'browse'],
      shortcut: hints.quickOpen,
    },
    {
      id: 'toggle-files',
      label: 'Toggle file tree',
      description: 'Show or hide workspace files',
      keywords: ['files', 'file tree', 'explorer', 'workspace', 'panel', 'drawer', 'sidebar', 'browse', '⌘\\', 'ctrl+\\'],
      shortcut: hints.files,
    },
    {
      id: 'previous-session',
      label: 'Previous session',
      description: 'Previous thread',
      keywords: ['older', 'up', 'back'],
      shortcut: hints.previousSession,
      disabled: !canPrevious,
      disabledReason: canPrevious ? undefined : 'No previous session',
    },
    {
      id: 'next-session',
      label: 'Next session',
      description: 'Next thread',
      keywords: ['newer', 'down', 'forward'],
      shortcut: hints.nextSession,
      disabled: !canNext,
      disabledReason: canNext ? undefined : 'No next session',
    },
    {
      id: 'previous-unseen',
      label: 'Previous unread session',
      description: 'Previous unseen session needing attention',
      keywords: ['unseen', 'unread', 'attention', 'needs', 'back', 'wrap'],
      shortcut: hints.previousUnseen,
      disabled: !canUnseen,
      disabledReason: canUnseen ? undefined : 'No unseen sessions',
    },
    {
      id: 'next-unseen',
      label: 'Next unread session',
      description: 'Next unseen session needing attention',
      keywords: ['unseen', 'unread', 'attention', 'needs', 'forward', 'wrap'],
      shortcut: hints.nextUnseen,
      disabled: !canUnseen,
      disabledReason: canUnseen ? undefined : 'No unseen sessions',
    },
    ...(input.queue ? [{
      id: 'search-queue' as const,
      label: 'Search queued prompts',
      description: 'Find a follow-up to review or edit in this chat',
      keywords: ['queue', 'follow-up', 'queued', 'steer', 'prompt'],
      disabled: !!queueBlocked,
      disabledReason: queueBlocked,
    }] : []),
    {
      id: 'jump-message',
      label: 'Jump to message…',
      description: 'Choose a user prompt',
      keywords: ['message', 'prompt'],
      shortcut: hints.jumpMessage,
      disabled: !!messages,
      disabledReason: messages,
    },
    {
      id: 'previous-message',
      label: 'Previous message',
      description: 'Go to the previous user prompt',
      keywords: ['message', 'prompt', 'previous prompt', 'previous user message'],
      shortcut: hints.previousMessage,
      disabled: !!previousPrompt,
      disabledReason: previousPrompt,
    },
    {
      id: 'next-message',
      label: 'Next message',
      description: input.promptNavigation?.latest ? 'Return to the latest message' : 'Go to the next user prompt',
      keywords: ['message', 'prompt', 'next prompt', 'next user message'],
      shortcut: hints.nextMessage,
      disabled: !!nextPrompt,
      disabledReason: nextPrompt,
    },
    {
      id: 'first-user-message',
      label: 'Jump to first user message',
      description: 'Go to the first prompt loaded in this chat',
      keywords: ['first user prompt', 'jump to first prompt'],
      disabled: !!messages,
      disabledReason: messages,
    },
    {
      id: 'last-user-message',
      label: 'Jump to last user message',
      description: 'Go to the last prompt loaded in this chat',
      keywords: ['last user prompt', 'jump to last prompt'],
      disabled: !!messages,
      disabledReason: messages,
    },
    {
      id: 'open-project',
      label: 'Quick switcher…',
      description: 'Search projects, sessions and files',
      keywords: ['workspace', 'folder', 'switch', 'recent', 'quick.open'],
      shortcut: hints.openProject,
    },
    {
      id: 'settings',
      label: 'Settings',
      description: 'Providers, models and updates',
      keywords: ['preferences', 'config', 'configuration'],
      shortcut: hints.settings,
    },
    ...(input.chatWindow ? [{
      id: 'new-chat-window' as const,
      label: 'New chat window',
      description: 'Start a separate chat in this project and keep your current draft here',
      keywords: ['window.new', 'fresh', 'blank', 'independent', 'detached'],
      shortcut: input.chatWindow.newShortcut,
      disabled: !!input.worker || !!input.chatWindow.newBlocked,
      disabledReason: input.worker ? 'Return to the primary chat' : input.chatWindow.newBlocked,
    }, {
      id: 'chat-window' as const,
      label: 'Open chat in a new window',
      description: 'Continue the current chat in a separate window',
      keywords: ['window', 'session', 'pop out', 'detached', 'live', 'transcript'],
      disabled: !!(primaryOnly ?? input.chatWindow.blocked),
      disabledReason: primaryOnly ?? input.chatWindow.blocked,
    }, {
      id: 'reopen-window' as const,
      label: 'Reopen closed window',
      description: 'Restore the most recently closed chat window',
      keywords: ['window.reopenClosed', 'reopen-window', 'restore', 'undo', 'detached'],
      disabled: !!input.chatWindow.reopenBlocked,
      disabledReason: input.chatWindow.reopenBlocked,
    }] : []),
    ...(input.settingsWindow ? [{
      id: 'settings-window' as const,
      label: 'Open display settings in a new window',
      description: 'Appearance, timeline and layout',
      keywords: ['settings.openWindow', 'preferences', 'pop out', 'detached'],
      shortcut: input.settingsWindow.shortcut,
      disabled: input.settingsWindow.blocked,
      disabledReason: input.settingsWindow.blocked ? 'Another action is in progress' : undefined,
    }] : []),
    {
      id: 'rename-session',
      label: 'Rename session…',
      description: 'Rename thread',
      keywords: ['title', 'edit', 'name'],
      shortcut: hints.rename,
      disabled: !!primaryOnly,
      disabledReason: primaryOnly,
    },
    {
      id: 'generate-title',
      label: 'Generate title…',
      description: 'Suggest a title from the first prompt',
      keywords: ['suggest', 'regenerate'],
      disabled: !!titleBlocked,
      disabledReason: titleBlocked,
    },
    {
      id: 'export-session',
      label: 'Export session JSON',
      description: 'Copy session JSON for chats without recordings',
      keywords: ['copy', 'clipboard', 'json', 'backup'],
      disabled: !hasSession,
      disabledReason: noSession,
    },
    {
      id: 'save-session-export',
      label: 'Save session JSON…',
      description: 'Save session JSON file including recordings',
      keywords: ['file', 'disk', 'save', 'dialog', 'json', 'export', 'backup'],
      disabled: !hasSession,
      disabledReason: noSession,
    },
    {
      id: 'save-session-markdown',
      label: 'Save session Markdown…',
      description: 'Save prompts and replies without tool output or reasoning',
      keywords: ['file', 'disk', 'md', 'export markdown', 'transcript', 'conversation'],
      disabled: !hasSession,
      disabledReason: noSession,
    },
    ...(input.openCodeExport ? [{
      id: 'save-session-opencode' as const,
      label: 'Save OpenCode JSON…',
      description: 'Choose saved chat text or redacted placeholders',
      keywords: ['export', 'conversation', 'text only', 'redacted', 'opencode', 'file'],
      disabled: !!openCodeExportBlocked,
      disabledReason: openCodeExportBlocked,
    }] : []),
    {
      id: 'import-session',
      label: 'Import session JSON…',
      description: 'Import a session export as a new thread',
      keywords: ['import', 'upload', 'open', 'json', 'load', 'backup'],
      disabled: !!importBlocked,
      disabledReason: importBlocked,
    },
    {
      id: 'import-opencode',
      label: 'Import OpenCode conversation (text only)…',
      description: 'Bring visible user and assistant text into a new thread',
      keywords: ['opencode', 'json', 'migrate', 'import'],
      disabled: !!importBlocked,
      disabledReason: importBlocked,
    },
    {
      id: 'import-opencode-files',
      label: 'Import OpenCode conversation with files…',
      description: 'Review embedded images, PDFs and recordings before importing',
      keywords: ['opencode', 'images', 'pdf', 'media', 'audio', 'video', 'recordings', 'attachments', 'migrate', 'json'],
      disabled: !!importBlocked,
      disabledReason: importBlocked,
    },
    {
      id: 'fork-session',
      label: 'Fork session',
      description: 'Duplicate thread',
      keywords: ['copy', 'duplicate', 'branch', 'clone', 'fork'],
      disabled: !hasSession || !!input.forkBlocked,
      disabledReason: noSession ?? input.forkBlocked,
    },
    {
      id: 'delete-session',
      label: 'Delete session…',
      description: 'Delete thread',
      keywords: ['remove', 'trash', 'erase', 'delete'],
      disabled: !hasSession,
      disabledReason: noSession,
    },
    ...(input.turnHistory ? [
      {
        id: 'undo-turn' as const,
        label: 'Undo last turn…',
        description: 'Review the latest request, replies and file changes',
        keywords: ['undo turn', '/undo turn', 'rewind', 'revert', 'chat', 'message'],
        disabled: !!undoTurnBlocked,
        disabledReason: undoTurnBlocked,
      },
      ...(input.turnHistory.keepFiles ? [{
        id: 'undo-turn-keep-files' as const,
        label: 'Undo last turn, keep files…',
        description: 'Review removing messages and returning the last request to your draft',
        keywords: ['undo turn', 'keep files', 'messages only', 'chat', 'rewind'],
        disabled: !!undoTurnBlocked,
        disabledReason: undoTurnBlocked,
      }] : []),
      {
        id: 'redo-turn' as const,
        label: 'Redo turn…',
        description: input.turnHistory.redoMessages
          ? 'Review restoring messages without changing files' : 'Review the messages and files from the last Undo',
        keywords: ['redo turn', '/redo turn', 'restore', 'chat', 'message'],
        disabled: !!redoTurnBlocked,
        disabledReason: redoTurnBlocked,
      },
    ] : []),
    {
      id: 'undo',
      label: 'Undo latest snapshot',
      description: 'Restore latest snapshot',
      keywords: ['restore', 'revert', 'rollback', 'files'],
      disabled: !!primaryOnly || busy,
      disabledReason: primaryOnly ?? busyReason,
    },
    {
      id: 'redo',
      label: 'Redo',
      description: 'Redo the last undone snapshot',
      keywords: ['redo', 'restore', 'snapshot', 'reapply', 'files'],
      disabled: !!primaryOnly || busy,
      disabledReason: primaryOnly ?? busyReason,
    },
    {
      id: 'toggle-inspector',
      label: inspectorOpen ? 'Hide inspector' : 'Show inspector',
      description: 'Toggle inspector',
      keywords: ['diff', 'tools', 'panel', 'drawer'],
      disabled: !hasSession,
      disabledReason: noSession,
    },
    {
      id: 'review',
      label: 'Review changes',
      description: 'Changed files and diffs',
      keywords: ['review', 'changes', 'changed', 'diff', 'files', 'snapshot', 'patch'],
      shortcut: hints.review,
      disabled: !hasSession,
      disabledReason: noSession,
    },
    {
      id: 'browser',
      label: 'Open browser',
      description: 'In-app browser with agent tools',
      keywords: ['browser', 'web', 'webview', 'preview', 'localhost', 'http', 'url', 'navigate', 'panel', 'drawer'],
      shortcut: hints.browser,
    },
    {
      id: 'toggle-terminal',
      label: 'Toggle terminal',
      description: 'Show or hide the integrated terminal',
      keywords: ['terminal', 'shell', 'pty', 'console', 'bash', 'zsh', 'panel', 'bottom', '⌘j', 'ctrl+j'],
      shortcut: hints.terminal,
    },
    {
      id: 'new-terminal',
      label: 'New terminal',
      description: 'Open a fresh shell in this workspace',
      keywords: ['shell', 'pty', 'console', 'bash', 'zsh', 'powershell', 'terminal tab'],
      shortcut: hints.newTerminal,
    },
    ...(input.reloadWorkspace ? [{
      id: 'reload-workspace' as const,
      label: 'Reload workspace settings',
      description: 'Apply global and project changes and keep your draft',
      keywords: ['config.reload', '/reload', 'reload config', 'reload configuration', 'reload project settings'],
      disabled: !!reloadBlocked,
      disabledReason: reloadBlocked,
    }] : []),
    ...(input.pinnedTools ? [{
      id: 'collapse-group' as const,
      label: 'Collapse group',
      description: 'Hide the tool calls pinned at the top of this chat',
      keywords: ['session.group.collapse', 'collapse tool group', 'hide activity'],
      disabled: !!input.pinnedTools.blocked,
      disabledReason: input.pinnedTools.blocked,
    }] : []),
    // Keep the local disclosure ahead of the model action for “compaction”.
    ...(input.compaction ? [{
      id: 'toggle-compaction' as const,
      label: 'Toggle compaction summary',
      description: input.compaction.open ? 'Hide the last visible summary' : 'Show the last visible summary',
      keywords: ['session.compaction.toggle', 'context compacted', 'show summary', 'hide summary'],
      disabled: !!input.compaction.blocked,
      disabledReason: input.compaction.blocked,
    }] : []),
    {
      id: 'compact',
      label: 'Compact context',
      description: 'Summarize the conversation into a compaction block',
      keywords: ['summarize', 'compress', 'summarise', 'context'],
      disabled: !!primaryOnly || busy,
      disabledReason: primaryOnly ?? busyReason,
    },
    {
      id: 'open-model',
      label: 'Open model menu',
      description: 'Switch model',
      keywords: ['model', 'llm', 'provider', 'switch'],
      shortcut: hints.modelPicker,
      disabled: !!input.modelBlocked,
      disabledReason: input.modelBlocked,
    },
    {
      id: 'cycle-variant',
      label: 'Cycle reasoning variant',
      description: 'Next reasoning effort',
      keywords: ['model', 'reasoning', 'effort', 'thinking', 'variant', 'cycle', 'next'],
      shortcut: hints.cycleVariant,
      disabled: !canCycleVariant || !!input.variantBlocked,
      disabledReason: canCycleVariant ? input.variantBlocked : 'This model has no reasoning variants',
    },
    {
      id: 'fast-mode',
      label: 'Fast mode',
      description: input.fast?.armed ? 'Turn off Fast and return to standard speed'
        : 'Review priority processing for one turn at an estimated 2× cost',
      keywords: ['model.speed.fast', 'toggle fast speed', 'priority'],
      disabled: !!speedBlocked,
      disabledReason: speedBlocked,
    },
    {
      id: 'cycle-speed',
      label: 'Cycle model speed',
      description: input.fast?.armed ? 'Switch to standard speed'
        : 'Review Fast for one turn at an estimated 2× cost',
      keywords: ['model.speed.cycle', 'cycle speed', 'standard'],
      disabled: !!speedBlocked,
      disabledReason: speedBlocked,
    },
    {
      id: 'focus-composer',
      label: 'Focus composer',
      description: 'Jump to prompt',
      keywords: ['prompt', 'input', 'type', 'write', 'ask'],
      shortcut: hints.focusComposer,
    },
    {
      id: 'prompt-mode-toggle',
      label: 'Toggle prompt mode',
      description: 'Switch between chat and local shell',
      keywords: ['prompt.mode.toggle'],
      shortcut: hints.togglePromptMode,
      disabled: Boolean(promptBlocked),
      disabledReason: promptBlocked,
    },
    {
      id: input.shellMode ? 'prompt-mode-normal' : 'prompt-mode-shell',
      label: input.shellMode ? 'Return to chat' : 'Enter shell mode',
      description: input.shellMode ? 'Resume your chat draft' : 'Run a local command in this chat’s directory',
      keywords: [input.shellMode ? 'prompt.mode.normal' : 'prompt.mode.shell'],
      disabled: Boolean(promptBlocked),
      disabledReason: promptBlocked,
    },
    {
      id: 'go-back',
      label: 'Go back',
      description: 'Return to the previously visited page',
      keywords: ['history'],
      shortcut: hints.goBack,
      disabled: !input.canGoBack,
      disabledReason: !input.canGoBack ? 'No earlier page available' : undefined,
    },
    {
      id: 'go-forward',
      label: 'Go forward',
      description: 'Revisit the next page in history',
      keywords: ['navigation'],
      shortcut: hints.goForward,
      disabled: !input.canGoForward,
      disabledReason: !input.canGoForward ? 'No later page available' : undefined,
    },
    {
      id: 'manage-mcp',
      label: 'Manage MCP servers',
      description: 'Connect, inspect or disable tool servers',
      keywords: ['integrations'],
      shortcut: hints.manageMcp,
      disabled: input.settingsLocked,
      disabledReason: input.settingsLocked ? 'Another action is in progress' : undefined,
    },
    {
      id: 'manage-providers',
      label: 'Manage providers',
      description: 'Connect a provider or update credentials',
      keywords: ['api key'],
      shortcut: hints.manageProviders,
      disabled: input.settingsLocked,
      disabledReason: input.settingsLocked ? 'Another action is in progress' : undefined,
    },
  ];
  const locked = input.settingsLocked ? 'Another action is in progress' : undefined;
  const agentBlocked = input.agentBlocked ?? locked ?? busyReason ?? (input.canCycleAgent ? undefined : 'No other primary agent');
  const tabBlocked = locked ?? (input.hasOtherTabs ? undefined : 'No other tab');
  const add = (
    id: PaletteCommandId, label: string, description: string, keywords: string[],
    shortcut?: string, blocked?: string,
  ) => commands.push({ id, label, description, keywords, shortcut, disabled: !!blocked, disabledReason: blocked });
  if (input.family?.rows.length) {
    const blocked = input.workerBlocked ?? locked;
    add('worker-sessions', 'Browse workers…', 'Search this chat and its worker transcripts',
      ['subagents', 'child', 'session.child.first'], hints.workerSessions, blocked);
    if (input.family.parent) {
      add('worker-parent', 'Open parent chat', 'Go up one level from this worker',
        ['subagent', 'session.parent'], hints.parentSession, blocked);
    }
    if (input.family.root) {
      add('worker-root', 'Open root chat', 'Return to the primary chat to send follow-ups',
        ['worker', 'subagent', 'session.root'], undefined, blocked);
    }
    if (input.family.previous && input.family.next) {
      add('worker-previous', 'Previous worker', 'Open the previous worker with this parent',
        ['sibling', 'subagent', 'session.child.previous'], undefined, blocked);
      add('worker-next', 'Next worker', 'Open the next worker with this parent',
        ['sibling', 'subagent', 'session.child.next'], undefined, blocked);
    }
  }
  add('search-commands', 'Search commands…', 'Show only actions', ['actions', 'commands.search'], hints.searchCommands);
  add('select-project', 'Select project…', 'Search by name or path', ['workspace', 'project.select'], hints.projectSwitch, locked);
  if (input.draftWorktree && !hasSession && !input.worker) {
    const draftBlocked = locked ?? busyReason ?? input.draftWorktree.blocked;
    add('select-draft-workspace', 'Choose draft workspace…', 'Show worktrees in this project',
      ['session.location.select', 'checkout', 'location', 'git'], input.draftWorktree.workspace, draftBlocked);
    add('choose-draft-branch', 'Choose base branch…', 'Choose where a new worktree starts',
      ['session.branch.choose', 'draft', 'git'], input.draftWorktree.branch, draftBlocked);
    add('cycle-draft-workspace', 'Cycle draft workspace…', 'Review new and existing worktree choices',
      ['session.location.cycle', 'draft', 'checkout', 'git'], input.draftWorktree.cycle, draftBlocked);
  }
  add('open-folder', 'Open folder…', 'Open a project from disk', ['directory', 'open project', 'project.open'],
    undefined, locked ?? busyReason ?? input.homeFolder?.blocked);
  if (input.homeFolder) {
    add('open-home', 'Open home folder…', 'Review the folder before switching projects',
      ['project.home', 'user directory'], input.homeFolder.shortcut, locked ?? busyReason ?? input.homeFolder.blocked);
  }
  add('archived-sessions', 'Archived sessions…', 'Open and restore an archived thread', ['sessions.archived'], undefined, locked);
  add('copy-session-id', 'Copy session ID', 'Copy the current chat identifier', ['session.copyID', 'clipboard'], undefined, noSession);
  add('copy-project', 'Copy project path', 'Copy the workspace folder', ['project.copyID', 'clipboard'], undefined,
    input.hasProject === false ? 'No open project' : undefined);
  if (input.archived) {
    add('unarchive-session', 'Unarchive session', 'Restore the current thread', ['session.unarchive'], hints.archiveSession, primaryOnly ?? locked);
  } else {
    add('archive-session', 'Archive session', 'Move this thread to the archive', ['session.archive'], hints.archiveSession, primaryOnly ?? locked);
  }
  add('move-session', 'Move session…', 'Choose a different project or worktree', ['session.move'], undefined, primaryOnly ?? locked ?? busyReason);
  add('toggle-dock', 'Toggle workspace dock', 'Hide the side panel or restore the last open panel',
    ['side', 'side.toggle'], hints.dock, input.dockBlocked ?? locked);
  if (input.panelLayouts) {
    const { chatOnly, split, hideBlocked, full, overlay } = input.panelLayouts;
    add('panel-chat-only', 'Chat only', 'Hide the workspace panel',
      ['panel.chatOnly', 'layout', 'hide panel'], chatOnly, hideBlocked ?? input.dockBlocked ?? locked);
    add('panel-split', 'Split panel', 'Show the last workspace panel beside the chat',
      ['panel.split', 'layout', 'show panel'], split, locked);
    if (full) add('panel-full', full.active ? 'Exit full panel' : 'Full panel',
      full.active ? 'Return to the previous layout' : 'Focus the workspace panel and keep the prompt available',
      ['panel.full', 'panel.focus', 'focus mode', 'layout'], full.shortcut, locked);
    if (full?.active && overlay) add('panel-overlay', overlay.shown ? 'Hide chat' : 'Show chat',
      overlay.shown ? 'Keep the prompt and return to the panel' : 'Follow the conversation without leaving Full panel',
      ['panel.focus.overlay', 'toggle stream', 'transcript'], overlay.shortcut, locked);
  }
  if (input.reviewExpansion) {
    const { expanded, shortcut } = input.reviewExpansion;
    add('expand-review', expanded ? 'Restore Review' : 'Expand Review',
      expanded ? 'Return Review to the workspace dock' : 'Use the full workspace width for the diff',
      [...(input.panelLayouts?.full ? [] : ['panel.focus']), 'width', 'resize', 'changes'], shortcut, locked);
  }
  add('toggle-sidebar', 'Toggle sidebar', 'Show or hide side tabs', ['sidebar.toggle'], hints.toggleSidebar,
    input.canToggleSidebar === false ? 'Requires Side tabs' : undefined);
  add('previous-tab', 'Previous tab', 'Switch to the previous open tab', ['tab.prev'], hints.prevTab, tabBlocked);
  add('next-tab', 'Next tab', 'Switch to the next open tab', ['tab.next'], hints.nextTab, tabBlocked);
  // The general close command follows the visible panel. Palette picks always
  // identify the current session, independent of the palette's return focus.
  add('close-session-tab', 'Close session tab', 'Close the active chat tab directly',
    ['tab.closeSession', 'close chat'], hints.closeSessionTab,
    locked ?? input.closeSessionBlocked ?? (input.hasActiveTab ? undefined : 'No active tab'));
  add('reopen-tab', 'Reopen closed tab', 'Restore the last closed tab', ['tab.reopenClosed'], hints.reopenClosedTab,
    locked ?? (input.canReopenTab ? undefined : 'No closed tab'));
  if (input.sectionHistory) {
    add('undo-tab-section', 'Undo tab section change', 'Restore the previous grouping in this project',
      ['tab.section.undo', 'group', 'organize', 'order'], undefined,
      locked ?? (input.sectionHistory.undo ? undefined : 'No section change to undo'));
    add('redo-tab-section', 'Redo tab section change', 'Reapply the last grouping change in this project',
      ['tab.section.redo', 'group', 'organize', 'order'], undefined,
      locked ?? (input.sectionHistory.redo ? undefined : 'No section change to redo'));
  }
  if (input.snoozedCount) {
    add('snoozed-tabs', 'Snoozed tabs…', 'Return a tab now or cancel a scheduled return',
      ['tab.snoozed', 'snooze', 'wake', 'return', 'later'], undefined, locked);
  }
  add('search-closed-tabs', 'Search recently closed tabs…', 'Restore a tab or open a recent chat',
    ['tab.closedSearch', 'tab history'], input.closedSearchShortcut, locked);
  add('zoom-in', 'Zoom in', 'Enlarge the interface', ['view.zoomIn'], hints.zoomIn);
  add('zoom-out', 'Zoom out', 'Shrink the interface', ['view.zoomOut'], hints.zoomOut);
  add('zoom-reset', 'Reset zoom', 'Restore the interface to 100%', ['view.resetZoom', 'actual size'], hints.zoomReset);
  add('cycle-text-rendering', 'Cycle text rendering', 'Switch to the next supported display option',
    ['text-rendering.cycle', 'font rendering'], undefined, locked ?? input.textRenderingBlocked);
  add('open-artifacts', 'Open chat artifacts', 'Browse local files and versions for this chat',
    ['artifact library', 'revisions', 'outputs'], undefined, input.artifactsBlocked ?? primaryOnly ?? locked);
  if (input.workingPlan) {
    add('show-working-plan', 'Show working plan', 'Review tasks and progress in the Inspector',
      ['/todos', 'tasks', 'progress', 'checklist', 'inspector'], undefined, input.workingPlan.blocked ?? locked);
  }
  if (input.goal) {
    add('manage-goal', 'Manage goal…', 'Review an objective, check progress, pause, resume or clear',
      ['/goal', 'objective', 'progress', 'resume', 'pause'], undefined, input.goal.blocked ?? locked);
    if (!primaryOnly && input.goal.status) {
      const blocked = input.goal.blocked ?? locked;
      if (input.goal.status === 'running') {
        add('pause-goal', 'Pause goal…', 'Check the running goal before pausing',
          ['/goal pause', 'goal.pause', 'stop objective'], undefined, blocked);
      } else {
        const change = blocked ?? busyReason ?? input.goal.changeBlocked;
        if (input.goal.status === 'paused') {
          add('resume-goal', 'Resume goal…', 'Review a new budget for the paused goal',
            ['/goal resume', 'goal.resume', 'continue objective'], undefined, change);
        }
        add('clear-goal', 'Clear goal…', 'Review removing the saved goal and keeping the chat',
          ['/goal clear', 'goal.clear', 'dismiss', 'reached', 'remove objective'], undefined, change);
      }
    }
  }
  if (input.sideQuestion) {
    add('side-question', 'Ask a side question', 'Review a one-time request without adding it to this chat',
      ['btw', '/btw', 'side', '/side', 'aside', 'temporary', 'question'], undefined, input.sideQuestion.blocked ?? locked);
  }
  if (input.contextUsage) {
    add('view-context-usage', 'View context usage', 'Inspect recent model steps, cache counts and chat totals',
      ['context', 'history', 'tokens', 'costs', 'limit'], undefined, input.contextUsage.blocked ?? noSession ?? locked);
  }
  if (input.workspaceStats) {
    add('workspace-stats', 'Workspace usage', 'Review local activity, tokens and estimated costs in this workspace',
      ['stats', 'history', 'activity', 'models', 'tokens', 'tools', 'spending'], undefined, input.workspaceStats.blocked ?? locked);
  }
  const diagnostics = locked ?? input.diagnosticsBlocked;
  const files = diagnostics ?? (input.diagnosticsFiles ? undefined : 'Requires the desktop app');
  add('inspect-diagnostics', 'Inspect diagnostics', 'Review local counts, catalog capabilities and provider setup',
    ['diag.inspect_capture', 'inspect live capture', 'troubleshooting', 'provider check', 'key source'], undefined, diagnostics);
  add('save-diagnostics', 'Save diagnostics…', 'Save a redacted capture to a new .tcdiag file',
    ['diag.save_capture', 'save capture'], undefined, files);
  add('export-logs', 'Export support log…', 'Review app details and event counts before saving a new JSON file',
    ['export logs', 'logs_export', 'support bundle', 'troubleshooting', 'diagnostics'], undefined, files);
  add('open-diagnostics', 'Open diagnostics…', 'Inspect a .tcdiag capture offline',
    ['diag.open_capture', 'open capture'], undefined, files);
  add('cycle-agent', 'Next agent', 'Cycle primary agents', ['agent.cycle'], hints.cycleAgent, agentBlocked);
  add('reverse-cycle-agent', 'Previous agent', 'Cycle primary agents in reverse', ['agent.cycle.reverse'], hints.reverseCycleAgent, agentBlocked);
  add('attach-file', 'Attach file…', 'Insert a workspace file into the draft', ['file.attach', 'context'], hints.attachFile,
    locked ?? (input.canAttachFile ? undefined : 'Open the chat composer'));
  if (input.reference) {
    add('attach-reference', 'Attach from reference…', 'Choose a text file or folder listing from a named local folder',
      ['reference.attach', 'reference manager', 'alias', 'context'], input.reference.shortcut || undefined,
      locked ?? input.reference.blocked);
  }
  add('stop-prompt', 'Stop response', 'Cancel the current turn', ['prompt.stop', 'interrupt'], 'Esc',
    !busy || input.cancelling ? 'No active turn' : locked);
  if (input.sessionJobs && hasSession && !input.worker && !input.shellMode) {
    add('session-jobs', 'Background jobs', 'Review output or stop a background shell in this chat',
      ['session.jobs', 'bash_output', 'bash_kill', 'processes', 'tasks'], undefined, input.sessionJobs.blocked ?? locked);
  }
  if (input.forkPrompt) {
    add('fork-prompt', 'Fork before prompt…', 'Start a new chat with a previous prompt ready to edit',
      ['fork', 'branch', 'message', 'copy', 'edit'], undefined, input.forkPrompt.blocked ?? locked);
  }
  if (input.canBackgroundShells && busy && !input.cancelling && !input.worker) {
    add('background-shells', 'Move commands to background', 'Keep running shell commands while the agent continues',
      ['session.background', 'detach', 'bash', 'jobs'], input.backgroundShortcut === false ? undefined : 'Ctrl+B', locked);
  }
  add('manage-secrets', 'Manage secrets', 'Add or edit environment variables', ['secret.set'], undefined, locked);
  if (input.workspaceAccess) {
    add('workspace-auto-accept', 'Workspace auto-accept…', 'This workspace · ' + input.workspaceAccess.label,
      ['permissions.autoaccept.project', 'project permissions', 'auto approve', 'workspace access'],
      undefined, locked ?? busyReason ?? input.workspaceAccess.blocked);
  }
  add('toggle-auto-accept', input.autoAccept ? 'Turn off default auto-accept' : 'Turn on default auto-accept',
    'Change the fallback for chats without an access choice', ['permissions.autoaccept', 'auto approve'], hints.toggleAutoAccept, locked);
  for (const choice of input.modelPresets ?? []) {
    const { slot, provider, modelId } = choice.preset;
    commands.push({
      id: `model-preset-${slot}`,
      label: 'Model preset ' + slot + ' · ' + choice.label,
      description: provider + ' / ' + modelId,
      keywords: ['favorite', 'favourite', 'reasoning', 'switch'],
      shortcut: choice.shortcut,
      disabled: !!choice.disabledReason,
      disabledReason: choice.disabledReason,
    });
  }
  return commands;
}

// Fold displayed names only. Action aliases, session IDs and workspace
// paths keep their own exact matching rules and always use original values.
function matchLabel(query: string) {
  const raw = query.trim();
  const accents = literalAccents(raw);
  const needle = foldSearchText(raw, accents);
  return (label: string) => !raw || (!!needle && foldSearchText(label, accents).includes(needle));
}

/**
 * Filter commands by query (trimmed, case-insensitive substring across id,
 * label, description and keywords). Empty queries keep the fixed order.
 */
export function filterPaletteCommands(
  commands: readonly PaletteCommand[],
  query: string,
): PaletteCommand[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return [...commands];
  // Exact action names should not crowd everyday searches for “session”.
  const prompt = needle === 'session.messages_last_user' ? 'last-user-message'
    : needle === 'session.message.user.previous' ? 'previous-message'
    : needle === 'session.message.user.next' ? 'next-message' : undefined;
  if (prompt) return commands.filter(command => command.id === prompt);
  const matches = matchLabel(query);
  const filtered = commands.filter(({ id, label, description, keywords }) =>
    matches([id, label, description, ...keywords].join(' ')));
  // Prefer the named review without crowding out Manage for generic goal queries.
  const action = /^(?:\/?goal[ .](clear|pause|resume)|(clear|pause|resume) goal)$/.exec(needle);
  if (action) {
    const id = (action[1] ?? action[2]) + '-goal';
    const first = filtered.find(c => c.id === id);
    if (first) return [first, ...filtered.filter(c => c !== first)];
  }
  // The exact OpenCode command takes precedence over partial sidebar matches.
  if (needle === 'side') {
    return [...filtered.filter(c => c.id === 'toggle-dock'), ...filtered.filter(c => c.id !== 'toggle-dock')];
  }
  return filtered;
}

/**
 * Filter recent sessions by title or project name (trimmed, case-insensitive,
 * newest first). Empty queries return the newest `limit` sessions; matching
 * queries return up to `limit` hits. Subagent child rows are never listed.
 * An exact reference ranks ahead of pinned threads before the limit is
 * applied. Callers supply only visible rows. Archive mode searches text only.
 */
export function filterPaletteSessions(
  sessions: readonly HomeSession[],
  query: string,
  limit: number = PALETTE_SESSION_LIMIT,
  pinned: readonly string[] = [],
  scope?: ReferenceInventory | 'archived',
): HomeSession[] {
  if (parseSessionMention(query)) {
    return scope === 'archived' ? []
      : matchSessionTitles(sessions, query, pinned, scope).slice(0, Math.max(0, Math.trunc(limit)));
  }
  // A stale or ambiguous reference cannot re-enter as a same-ID literal
  // title match. Keep other chats mentioning the token searchable.
  const id = scope === 'archived' ? null : parseSessionReference(query);
  const reference = id && scope !== 'archived' ? referenceMatch(sessions, id, scope) : null;
  const sorted = sortHomeSessions(sessions.filter((session) => session.parent_id === null && session.id !== id));
  const matches = matchLabel(query);
  const matched = query.trim()
    ? sorted.filter(session => matches(homeSessionTitle(session)) || matches(homeSessionProject(session)))
    : sorted;
  return referenceFirst(orderPinnedFirst(matched, pinned), reference).slice(0, Math.max(0, Math.trunc(limit)));
}

export type PaletteEntry =
  | QuickMessage
  | { kind: 'worker'; choice: WorkerChoice; disabledReason?: string }
  | { kind: 'closed'; hit: ClosedHit }
  | { kind: 'recent'; hit: ClosedHit }
  | { kind: 'setting'; setting: SettingHit; disabledReason?: string }
  | { kind: 'filter'; project: SidebarProject | null }
  | { kind: 'draft'; project: SidebarProject }
  | { kind: 'project'; project: SidebarProject; disabledReason?: string }
  | { kind: 'command'; command: PaletteCommand }
  | { kind: 'session'; session: HomeSession; scoped?: boolean; reference?: boolean; verified?: boolean }
  | { kind: 'file'; file: WorkspaceFileMatch };

/** Stable React key / aria option id for an entry. */
export function paletteEntryKey(entry: PaletteEntry): string {
  if (entry.kind === 'message') return quickMessageKey(entry.target);
  if (entry.kind === 'worker') return 'worker:' + entry.choice.id;
  if (entry.kind === 'closed') return 'closed:' + entry.hit.tab?.id;
  if (entry.kind === 'recent') return 'recent:' + entry.hit.sessionId;
  if (entry.kind === 'setting') return 'setting:' + entry.setting.tab + ':' + entry.setting.label;
  if (entry.kind === 'filter') return 'filter:' + JSON.stringify([entry.project?.path, entry.project?.name]);
  if (entry.kind === 'draft') return 'draft:' + JSON.stringify([entry.project.path, entry.project.name]);
  if (entry.kind === 'project') return `project:${entry.project.path}`;
  if (entry.kind === 'command') return `command:${entry.command.id}`;
  if (entry.kind === 'session' && entry.verified) {
    return `quick-session:${entry.session.id}:${entry.session.created_at}:${entry.session.workspace_path}`;
  }
  if (entry.kind === 'session' && entry.reference) {
    return `reference:${entry.session.id}:${entry.session.created_at}:${entry.session.workspace_path}`;
  }
  if (entry.kind === 'session') return entry.scoped
    ? `project-session:${entry.session.id}:${entry.session.created_at}`
    : `session:${entry.session.id}`;
  return `file:${entry.file.path}`;
}

/** Session and file rows are always selectable; commands only when enabled. */
export function isPaletteEntrySelectable(entry: PaletteEntry): boolean {
  if (entry.kind === 'closed' || entry.kind === 'recent') return !entry.hit.disabledReason;
  if (entry.kind === 'project' || entry.kind === 'setting' || entry.kind === 'worker') return !entry.disabledReason;
  return entry.kind !== 'command' || entry.command.disabled !== true;
}

/**
 * T69: bound the host's workspace-file matches to the Files section cap.
 * The host already filters/ranks by the query; this only keeps the list
 * bounded and handles a missing/negative limit defensively.
 */
export function boundPaletteFiles(
  files: readonly WorkspaceFileMatch[],
  limit: number = PALETTE_FILE_LIMIT,
): WorkspaceFileMatch[] {
  return files.slice(0, Math.max(0, Math.trunc(limit)));
}

export interface PaletteScope {
  inventory?: ReferenceInventory;
  /** A copied full file path was submitted in the active workspace. */
  directFile?: boolean;
  verifySelection?: boolean;
  showQuickActions?: boolean;
  workers?: readonly WorkerChoice[];
  workerBlocked?: string;
  closedSearch?: ClosedSearch;
  includeSettings?: boolean;
  settingsBlocked?: string;
  showLanguageServers?: boolean;
  /** Active root chat's open files, shown before a search is entered. */
  recentFiles?: readonly WorkspaceFileMatch[];
  mode?: PaletteMode;
  projects?: readonly SidebarProject[];
  projectBlocked?: string;
  archived?: readonly HomeSession[];
}

export type PaletteGroup = PaletteEntry['kind'];
export interface PaletteResults {
  order: PaletteGroup[];
  projects: Extract<PaletteEntry, { kind: 'project' }>[];
  commands: PaletteCommand[];
  sessions: HomeSession[];
  /** Workspace matches, or files already open in the current chat. */
  files: WorkspaceFileMatch[];
  /** Flat keyboard order always follows the visible sections. */
  entries: PaletteEntry[];
}

/** Projects appear first in the quick switcher. A typed query searches
 * every known folder, including ones outside the five most recent. */
export function paletteResults(
  commands: readonly PaletteCommand[],
  sessions: readonly HomeSession[],
  query: string,
  pinned: readonly string[] = [],
  files: readonly WorkspaceFileMatch[] = [],
  scope: PaletteScope = {},
): PaletteResults {
  const { mode = 'all' } = scope;
  // A full token targets session metadata only. In particular, a similarly
  // named folder or command must not become the default action on a miss.
  const mention = parseSessionMention(query);
  if (mention) {
    const normal = mode === 'all' || mode === 'quick' || mode === 'sessions';
    const matches = normal ? filterPaletteSessions(sessions, query,
      mode === 'all' ? PALETTE_SESSION_LIMIT : Number.MAX_SAFE_INTEGER, pinned, scope.inventory) : [];
    return {
      order: ['session'], projects: [], commands: [], sessions: matches, files: [],
      entries: matches.map((session) => ({
        kind: 'session', session,
        ...(session.id === mention && { reference: true }),
        ...(scope.verifySelection && { verified: true }),
      })),
    };
  }
  if (mode === 'workers') {
    const workers = scope.workers ?? [];
    const needle = query.trim().normalize().toLowerCase();
    const matches = matchLabel(query);
    const hits = sessionDescendants(
      workers.map((row) => ({ id: row.id, parent_id: row.parentId })),
      workers.filter((row) => matches(row.title) ||
        row.id.toLowerCase().startsWith(needle)).map((row) => row.id),
    );
    return {
      order: ['worker'], projects: [], commands: [], sessions: [], files: [],
      entries: workers.filter((row) => hits.has(row.id)).map((choice) => ({
        kind: 'worker', choice,
        disabledReason: choice.id === choice.sourceId ? 'Current' : scope.workerBlocked,
      })),
    };
  }
  if (mode === 'closed') {
    const hits = scope.closedSearch ? closedSearchRows(sessions, query, scope.closedSearch) : [];
    return {
      order: ['closed', 'recent'], projects: [], commands: [], sessions: [], files: [],
      entries: hits.map((hit): PaletteEntry => hit.tab ? { kind: 'closed', hit } : { kind: 'recent', hit }),
    };
  }
  const needle = query.trim().toLowerCase();
  const projects: PaletteResults['projects'] = [];
  if (mode === 'quick' || mode === 'projects') {
    const exact = projectRoot(query, scope.projects ?? []);
    const matches = matchLabel(query);
    for (const project of scope.projects ?? []) {
      if (project.path === exact) {
        projects.unshift({ kind: 'project', project, disabledReason: scope.projectBlocked });
      } else if (matches(project.name) ||
          project.path.toLowerCase().includes(projectPathNeedle(project.path, needle))) {
        projects.push({ kind: 'project', project, disabledReason: scope.projectBlocked });
      }
      if (!needle && mode === 'quick' && projects.length === PALETTE_PROJECT_LIMIT) break;
    }
  }
  const available = mode === 'commands' ? commands.filter((c) => c.id !== 'search-commands')
    : mode === 'quick' && scope.showQuickActions && needle ? commands
    : mode === 'projects' || mode === 'quick' ? commands.filter(c => c.id === 'open-folder' || c.id === 'open-home')
    : mode === 'archived' || mode === 'sessions' ? [] : commands;
  const matchedCommands = filterPaletteCommands(
    mode === 'projects' ? available : available.filter(c => c.id !== 'open-home'), query,
  );
  const matchedSessions = mode === 'commands' || mode === 'projects' ? []
    : mode === 'archived' ? filterPaletteSessions(scope.archived ?? [], query, Number.MAX_SAFE_INTEGER, [], 'archived')
    : filterPaletteSessions(sessions, query, mode === 'sessions' || (mode === 'quick' && needle)
      ? Number.MAX_SAFE_INTEGER : PALETTE_SESSION_LIMIT, pinned, scope.inventory);
  const reference = (mode === 'all' || mode === 'quick' || mode === 'sessions') &&
    matchedSessions[0]?.id === parseSessionReference(query)
    ? matchedSessions[0] : null;
  const matchedFiles = mode === 'all' || mode === 'quick'
    ? (needle ? boundPaletteFiles(files) : boundPaletteFiles(scope.recentFiles ?? [], 5))
    : [];
  const sessionEntries = matchedSessions.map((session): PaletteEntry => ({
    kind: 'session', session,
    ...(session === reference && { reference: true }),
    ...(scope.verifySelection && { verified: true }),
  }));
  const fileEntries = matchedFiles.map((file) => ({ kind: 'file' as const, file }));
  const settingEntries = needle && scope.includeSettings && (mode === 'all' || mode === 'quick')
    ? paletteSettings(query, scope.showLanguageServers).map((setting) => ({ kind: 'setting' as const, setting, disabledReason: scope.settingsBlocked }))
    : [];
  const commandEntries = matchedCommands.map((command) => ({ kind: 'command' as const, command }));
  const order: PaletteGroup[] = mode === 'quick' || mode === 'projects'
    ? ['project', 'session', 'setting', 'file', 'command']
    : ['command', 'setting', 'file', 'session'];
  if (reference) order.unshift(...order.splice(order.indexOf('session'), 1));
  else if (scope.directFile && order.includes('file')) order.unshift(...order.splice(order.indexOf('file'), 1));
  const groups = { command: commandEntries, file: fileEntries, project: projects, session: sessionEntries,
    setting: settingEntries, filter: [], draft: [], closed: [], recent: [], worker: [], message: [] };
  return {
    order,
    commands: matchedCommands,
    projects,
    sessions: matchedSessions,
    files: matchedFiles,
    entries: order.flatMap<PaletteEntry>((group) => groups[group]),
  };
}

/** Start each visible section on its first enabled row, skipping whole
 * disabled sections. The entries are already in the rendered group order. */
export function paletteSectionStarts(entries: readonly PaletteEntry[]): number[] {
  const starts: number[] = [];
  let previous: PaletteGroup | undefined;
  entries.forEach((entry, index) => {
    if (entry.kind !== previous && isPaletteEntrySelectable(entry)) {
      starts.push(index);
      previous = entry.kind;
    }
  });
  return starts;
}

/** Up from the middle goes to the start of this section before the previous
 * one. With no active row, pick the first or last section deliberately. */
export function movePaletteSection(starts: readonly number[], current: number, direction: 1 | -1): number {
  if (direction === 1) return starts.find((index) => index > current) ?? starts[0] ?? -1;
  const next = starts.findIndex((index) => index >= current);
  return starts.at(next > 0 ? next - 1 : -1) ?? -1;
}

export type PaletteMove = 'next' | 'previous' | 'next-section' | 'previous-section' | 'first' | 'last';

/** Leave editing and selection chords to the text field. On macOS the
 * native Ctrl+N/P bindings use the typed letter, falling back to the key's
 * position on non-Latin layouts only. */
export function paletteMove(
  event: KeyEventLike, mac: boolean, keymap?: EffectiveKeymap, anchor?: HTMLInputElement | null,
): PaletteMove | null {
  const { key, ctrlKey, metaKey, altKey } = event;
  if (event.shiftKey || event.isComposing || event.keyCode === 229 || (metaKey && !mac)) return null;
  if (ctrlKey) return pickerStep(event, { mac, keymap, anchor });
  if (altKey || metaKey) {
    return key === 'ArrowDown' ? 'next-section' : key === 'ArrowUp' ? 'previous-section' : null;
  }
  if (key === 'Home') return 'first';
  if (key === 'End') return 'last';
  return key === 'ArrowDown' ? 'next' : key === 'ArrowUp' ? 'previous' : null;
}

/** First selectable index (commands, files, then sessions), or -1. */
export function firstSelectableIndex(entries: readonly PaletteEntry[]): number {
  return entries.findIndex((entry) => isPaletteEntrySelectable(entry));
}

/**
 * Move the active index by `direction` (+1 down / -1 up), wrapping at both
 * ends and skipping disabled commands. Starting from -1 (nothing active):
 * down lands on the first selectable entry, up on the last selectable entry.
 * Returns -1 when no entry is selectable.
 */
export function movePaletteIndex(
  entries: readonly PaletteEntry[],
  current: number,
  direction: 1 | -1,
): number {
  const count = entries.length;
  if (count === 0) return -1;
  const start = current < 0 ? (direction === 1 ? -1 : 0) : current;
  for (let step = 1; step <= count; step += 1) {
    const index = (((start + direction * step) % count) + count) % count;
    const entry = entries[index];
    if (entry && isPaletteEntrySelectable(entry)) return index;
  }
  return -1;
}
