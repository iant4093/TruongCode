// Composer docked at the bottom of the workbench column: auto-growing textarea,
// Send / Queue / Steer / Stop buttons, keyboard conventions (Enter sends,
// Shift+Enter newline, Cmd/Ctrl+Enter sends, Alt+Enter queues first; while a
// turn is running the Follow-up behavior preference decides Enter — T55:
// Steer (default) injects the prompt into the running turn at the next step
// boundary; Queue (T23) parks it for auto-send after the turn; Alt+Enter always
// does the other one), opencode-style `/` command and `@` workspace-file
// popups, focus handling driven by `focusSignal`, and the composer-centric
// toolbar: the custom primary agent picker (T65; only shown when custom
// primary agents exist), the per-chat access-mode control (T60: Ask / Accept
// edits / Accept all — there is no Build/Plan picker), the model trigger (opens
// the App-owned searchable model picker dialog) and the reasoning-variant
// dropdown live
// inside the card, while the footer shows only the current project switcher
// plus workspace path like OpenCode's `project ⌄ /path`.
// Prompt history (T18): ArrowUp at the beginning recalls sent prompts.
// Navigate recalled prompts from either end and use ArrowDown to return
// to the draft. Keyboard hints live in the textarea tooltip/aria
// instead of persistent footer chatter; the footer's right side appears only
// while a turn is busy or the view is syncing. While busy it also carries a
// short `Enter steers · Alt+Enter queues` (or the Queue-preference equivalent)
// hint and a quiet Steer/Queue button next to Stop.
import {
  memo,
  useCallback,
  useEffect,
  useId,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import type {
  ChangeEvent,
  CSSProperties,
  ClipboardEvent as ReactClipboardEvent,
  DragEvent as ReactDragEvent,
  FormEvent,
  KeyboardEvent,
  MouseEvent,
  PointerEvent,
  ReactNode,
  Ref,
  RefObject,
} from 'react';
import {
  ArrowDownToLine,
  ArrowUp,
  AtSign,
  Bot,
  Brain,
  Check,
  ChevronDown,
  ChevronsUpDown,
  CornerDownRight,
  Cpu,
  FileAudio,
  FileDiff,
  FileText,
  FileVideo,
  Folder,
  GitBranch,
  ListPlus,
  LockKeyhole,
  MessageSquare,
  Pencil,
  Plus,
  Quote as QuoteIcon,
  Shield,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Square,
  Terminal,
  Undo2,
  X,
  Zap,
} from 'lucide-react';
import {
  pickImageFiles,
  pickLocalContext,
  pickPdfFiles,
  pickRecordingFiles,
  inspectRecordingAttachment,
  readRecordingAttachment,
  pickWorkspaceFile,
  readImageAttachment,
  readPdfAttachment,
  workspaceRelativePath,
  type AgentMode,
  type AgentOption,
  type ComposerCommand,
  type ComposerSkill,
  type HomeSession,
  type ModelDto,
  type ReadLocalContext,
  type ReasoningEffort,
  type ReasoningVariant,
} from '../contract';
import type { AttachmentRead } from '../lib/sendRecovery';
import type { MediaReview } from '../lib/inputMedia';
import {
  isRecordingFile, MAX_RECORDINGS, RECORDING_ERRORS, recordingError, recordingKind, recordingMime,
} from '../lib/recordings';
import { composerKey, composerKeyHints, defaultComposerKeys, type DirectSubmit, type QueueIntent } from '../lib/composerKeys';
import {
  ariaKeyshortcutsForChord, DICTATION_CHORD, dictationShortcutAvailable, formatChord,
  matchesDictationShortcut, matchesFixedStopTurn, resolveKeymapAction, type EffectiveKeymap,
} from '../lib/keymap';
import { guardStopKey } from '../lib/sessionStop';
import { pickerAliases, pickerFieldStep } from '../lib/pickerNavigation';
import { optionInView, visibleOptionAtEdge } from '../lib/optionVisibility';
import { AttachmentHistory, type MediaSelection } from '../lib/attachmentHistory';
import { canReadTextDrop, contextPickError, CONTEXT_ERRORS, MAX_CONTEXT_BYTES } from '../lib/localContext';
import { AttachmentContext } from './AttachmentContext';
import { BackgroundShellHint } from './BackgroundShellHint';
import { ComposerDraftSize, PastedTextTools } from './ComposerTextTools';
import {
  composerClipboard, copyLinkedText, inlineText, longDraft, pasteAsContext, pastedContext, pasteLinkedText, plainPasteError,
  type LocalCopy,
} from '../lib/composerPaste';
import { fileMentionEdit, type FileMentionTarget } from '../lib/fileMention';
import { availableBehindDock } from '../lib/workspaceDockOverlay';
import { ReferencePicker } from './ReferencePicker';
import { WorkspaceContextReview, type WorkspaceReview } from './WorkspaceContextReview';
import {
  workspaceContextEdit, workspaceMention, workspaceMentionLabel, type WorkspaceContextRead,
} from '../lib/workspaceContext';
import {
  ATTACHMENT_ERRORS,
  IMAGE_ACCEPT,
  IMAGE_ERRORS,
  MAX_ATTACHMENT_COUNT,
  PDF_ACCEPT,
  attachmentKind,
  clipboardAttachmentFiles,
  droppedFiles,
  formatImageSize,
  imageOptimizationNote,
  imageOptimizationSummary,
  isPendingContext,
  isPendingImage,
  isPendingRecording,
  isPdfFile,
  removePendingAttachment,
  resolveImageQueueAction,
  stageAttachmentFiles,
  stageAttachments,
  stageLocalContext,
  stageReadDocuments,
  stageReadImageAttachments,
  transferHasFiles,
  uniqueErrors,
  type AttachmentStageResult,
  type PendingAttachment,
} from '../lib/attachments';
import { HeldControl } from './UnsentMessages';
import { isHeldQuote } from '../lib/parkedQuotes';
import {
  attachmentChoices, changedRange, insertAttachmentMention, matchingAttachments,
  moveAttachmentMarks, removeAttachmentMentions,
  type AttachmentChoice, type MediaChange, type MediaEdit,
} from '../lib/attachmentMentions';
import {
  bindFieldPaste, deleteFieldRange, insertFieldText, mixedEditHistory, nativeEditAvailable, pastePlainShortcut, trackNativeEdits,
} from '../lib/fieldEdit';
import {
  COMPOSER_PLACEHOLDER,
  COMPOSER_QUEUE_PLACEHOLDER,
  COMPOSER_STEER_PLACEHOLDER,
  MAX_AGENT_ITEMS,
  MAX_COMPOSER_ITEMS,
  MAX_SESSION_ITEMS,
  MAX_SKILL_ITEMS,
  MAX_SLASH_ITEMS,
  applyMention,
  buildMentionItems,
  detectComposerTrigger,
  turnCommand,
  directoryArgument,
  filterCommandPopup,
  filterWorkspaceFiles,
  groupMentionItems,
  indexedDirectories,
  isMentionableSkillId,
  mentionEmptyLabel,
  removeMention,
  stepMentionIndex,
  type MentionGroup,
  type MentionItem,
} from '../lib/composer';
import { reviewedChoiceIndex, type PopupItem } from '../lib/composerChoice';
import {
  catalogMatches, currentCatalogModel, currentCatalogProject, modelCatalog, projectCatalog,
  type CatalogMention, type ProjectMentions,
} from '../lib/catalogMentions';
import { windowVisible } from '../lib/visibility';
import { composerFileQuery, composerOpenFiles, composerSample, useComposerFiles } from '../lib/composerFiles';
import { useMcpSkillMentions } from '../lib/mcpSkillMentions';
import type { FileTabs } from '../lib/fileTabs';
import { agentAvailable, agentDisplayName, agentModelBadge, offeredAgents, UNAVAILABLE_AGENT } from '../lib/agents';
import {
  ACCESS_MODE_OPTIONS,
  accessModeDescription,
  accessModeLabel,
  type AccessMode,
} from '../lib/accessMode';
import type { HistoryDirection } from '../lib/drafts';
import { describeError } from '../lib/format';
import { goalCommand, isPrivateCommand, isPrivatePrefix, setupCommand, sideCommand } from '../lib/secretCommands';
import { MAX_QUEUE_ITEMS, resolveComposerSubmitAction } from '../lib/followups';
import { canReviewFromField, queueEnterKey, type ReviewFirstQueued } from '../lib/queueEnter';
import { firstPromptVisible } from '../lib/queueFocus';
import type { FirstQueuedEdit } from '../lib/queueSearch';
import { homeSessionTitle } from '../lib/home';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import {
  isMentionableSessionId,
  sessionMentionMeta,
  sessionMentionTarget,
  sessionQueryId,
} from '../lib/sessionMentions';
import {
  COMPOSER_QUOTE_PLACEHOLDER,
  COMPOSER_QUOTE_QUEUE_PLACEHOLDER,
  COMPOSER_QUOTE_STEER_PLACEHOLDER,
  MAX_QUOTES,
  QUOTE_COPY,
  editingQuoteComment,
  hasSendablePrompt,
  quoteSourceLabel,
  type MessageQuote,
  type QuoteCommentAction,
} from '../lib/messageQuotes';
import { reviewQuoteTarget } from '../lib/reviewCommentReveal';
import { isDetachedExcerpt, sourceQuoteReview, sourceQuoteTarget, type SourceQuoteChecks } from '../lib/sourceCommentQuotes';
import { QuoteCommentEditor } from './QuoteCommentEditor';
import type { CommentProject } from '../lib/commentFiles';
import type { FollowUpBehavior } from '../lib/preferences';
import { useDictation } from '../lib/dictation';
import { searchablePrompts, type PromptHistorySource } from '../lib/promptHistory';
import { PromptHistory } from './PromptHistory';
import { DictationControls } from './DictationControls';
import { isTauri } from '../lib/tauri';
import type { ComposeTarget } from '../lib/typeToCompose';
import { modelDisplayLabel, workspaceBasename, type ShortcutAria } from '../lib/view';
import { placeComposerMenu } from '../lib/composerPopover';
import type { DirectoryEdit } from '../lib/directoryIntent';
import type { ComposerViewport } from '../lib/composerScroll';
import { plainDraftPosition, type DraftEditing } from '../lib/composerUndo';
import { Dropdown } from './Dropdown';
import { PLUS_MENU_ID, PlusMenu, type PlusMenuAction } from './PlusMenu';
import { PROJECT_MENU_ID } from './ProjectMenu';
import { Spinner } from './ui';
import { WORKTREE_MENU_ID } from './WorktreeMenu';

const MIN_HEIGHT = 46;
const MAX_HEIGHT = 192;

// The resize callback and fallback observer stay mounted across chats.
// Bind them to the live field alone, outside the per-chat callbacks.
function useFieldSizing(textareaRef: RefObject<HTMLTextAreaElement | null>) {
  // Native field sizing tracks wraps, fonts, IME edits and dock width without
  // synchronously laying out a long transcript to read scrollHeight per key.
  const nativeSize = useMemo(() =>
    typeof CSS !== 'undefined' && CSS.supports?.('field-sizing', 'content') === true, []);
  const resize = useCallback(() => {
    if (nativeSize) return;
    const textarea = textareaRef.current;
    if (!textarea) return;
    // At minimum height the current scrollHeight is already sufficient to
    // detect wrapping. Taller fields must shrink before measuring deletions.
    if (textarea.style.height !== MIN_HEIGHT + 'px') textarea.style.height = 'auto';
    const content = textarea.scrollHeight;
    const next = Math.min(Math.max(content, MIN_HEIGHT), MAX_HEIGHT);
    textarea.style.height = next + 'px';
    textarea.style.overflowY = content > MAX_HEIGHT ? 'auto' : 'hidden';
  }, [nativeSize, textareaRef]);

  useEffect(() => {
    if (nativeSize) return;
    // Older WebViews need remeasurement after changes to the sidebar or dock
    // as well. Ignore block-size changes from the measurement itself.
    const card = textareaRef.current?.parentElement;
    let width: number | undefined;
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(([entry]) => {
      if (!entry || entry.contentRect.width === width) return;
      width = entry.contentRect.width;
      resize();
    });
    if (card) observer?.observe(card);
    window.addEventListener('resize', resize);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', resize);
    };
  }, [nativeSize, resize, textareaRef]);
  return { nativeSize, resize };
}

function editablePrompt(field: HTMLTextAreaElement | null): field is HTMLTextAreaElement {
  return !!field && !field.disabled && !field.readOnly;
}

const queueList = () => document.querySelector<HTMLOListElement>('[data-testid="followup-queue"] .followup-queue-list');

function firstEditVisible(edit: FirstQueuedEdit) {
  const list = queueList();
  const row = list?.firstElementChild;
  const label = row?.querySelector<HTMLElement>('[data-queue-text]');
  return row?.getAttribute('data-queue-index') === '0' && label?.title === edit.item.text &&
    !label.classList.contains('is-checking') && !!row.querySelector('[data-queue-edit]:enabled') &&
    !list?.querySelector('[data-queue-lifted]') &&
    firstPromptVisible(list, edit.item);
}

// Scrolling, compact mode and keyboard dragging can hide the first prompt
// without changing the queue. Keep the hint in sync and recheck on keydown.
function useVisibleQueueEdit(edit: FirstQueuedEdit | undefined) {
  const [visible, setVisible] = useState(false);
  useLayoutEffect(() => {
    const list = edit && queueList();
    if (!edit || !list) {
      setVisible(false);
      return;
    }
    const update = () => setVisible(firstEditVisible(edit));
    const resize = typeof ResizeObserver === 'function' ? new ResizeObserver(update) : undefined;
    resize?.observe(list);
    const changes = new MutationObserver(update);
    changes.observe(list, { subtree: true, childList: true, attributes: true,
      attributeFilter: ['hidden', 'disabled', 'data-queue-lifted', 'data-queue-item', 'title', 'class'] });
    list.addEventListener('scroll', update);
    update();
    return () => {
      resize?.disconnect();
      changes.disconnect();
      list.removeEventListener('scroll', update);
    };
  }, [edit]);
  return visible ? edit : undefined;
}

// Reveal the focused control or completion inside its own list. Scrolling
// the viewport would move the transcript or take the editor off screen.
function revealInComposer(list: HTMLElement | null, control: Element | null) {
  if (!control || !list?.contains(control) || !list.clientHeight ||
      list.scrollHeight <= list.clientHeight || list.closest('[hidden], [inert]')) return;
  const range = list.getBoundingClientRect();
  const target = control.getBoundingClientRect();
  if (!range.height || !target.height) return;
  const scale = list.currentCSSZoom || range.height / (list.offsetHeight || list.clientHeight);
  const top = range.top + list.clientTop * scale;
  const height = list.clientHeight * scale;
  const delta = target.top < top || target.height > height
    ? target.top - top : Math.max(0, target.bottom - top - height);
  if (delta) list.scrollTop += delta / scale;
}

// A preview can stay focused when the window, dock or app zoom changes.
function observeStaged(list: HTMLDivElement | null) {
  if (!list || typeof ResizeObserver !== 'function') return;
  const observer = new ResizeObserver(() => revealInComposer(list, document.activeElement));
  observer.observe(list);
  return () => observer.disconnect();
}

type ReferenceCommand = ((anchor: HTMLElement | null) => boolean) | null;
const NO_HIDDEN_MODELS: readonly string[] = [];

function isCatalog(item?: PopupItem): item is CatalogMention {
  return item?.kind === 'project' || item?.kind === 'model';
}

function refreshTextInput(type: string) {
  return ['insertText', 'insertCompositionText', 'insertFromComposition', 'deleteCompositionText',
    'deleteByComposition', 'deleteContentBackward', 'deleteContentForward'].includes(type);
}

interface PopupChoice {
  owner: object;
  catalogOwner?: object;
  historySignal: number;
  value: string;
  kind: 'slash' | 'mention' | 'directory';
  start: number;
  end: number;
  retiredSession?: string;
  /** Null after a refresh or manual scroll, until a fresh gesture. */
  item: PopupItem | null;
  scrolled?: 'choice' | 'preview';
}

type RevealQuote = (quote: MessageQuote, anchor: HTMLButtonElement) => void;

function QuoteLocation({ quote, checks, onFile, onReview, disabled }: {
  quote: MessageQuote;
  checks?: SourceQuoteChecks;
  onFile?: RevealQuote;
  onReview?: RevealQuote;
  disabled: boolean;
}) {
  if (quote.commentDraft !== undefined) return null;
  const file = onFile && sourceQuoteTarget(checks, quote);
  const reveal = file ? onFile : reviewQuoteTarget(quote) ? onReview : undefined;
  if (!reveal) return null;
  const label = file ? 'Show in File' : 'Show in Review';
  const Icon = file ? FileText : FileDiff;
  return (
    <button type="button" className="composer-quote-action composer-quote-reveal"
      title={label} aria-label={label} disabled={disabled} aria-disabled={file?.checking || undefined}
      onMouseDown={event => { if (event.button === 0) event.preventDefault(); }}
      onKeyDown={event => {
        if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      }}
      onClick={event => { if (!file?.checking) reveal(quote, event.currentTarget); }}>
      <Icon size={13} aria-hidden /><span>{label}</span>
    </button>
  );
}

function QuotePreview({ quote, checks, onKeep, disabled, controlKey }: {
  controlKey?: string;
  quote: MessageQuote;
  checks?: SourceQuoteChecks;
  onKeep?: (quote: MessageQuote) => void;
  disabled: boolean;
}) {
  const review = sourceQuoteReview(checks, quote);
  const press = useRef<SourceQuoteChecks | null>(null);
  return (
    <>
      {review && (
        <div className="composer-quote-review" data-review-needed={!review.approved || undefined}>
          <span role="status">{review.message}</span>
          {review.canKeep && onKeep && (
            <HeldControl guard={isDetachedExcerpt(quote)} key={isDetachedExcerpt(quote) ? controlKey : undefined}
              className="composer-quote-action" disabled={disabled}
              aria-disabled={review.approved}
              onPointerDownCapture={() => { press.current = checks ?? null; }}
              onPointerCancelCapture={() => { press.current = null; }}
              onKeyDownCapture={event => {
                if (event.key !== 'Enter' && event.key !== ' ') return;
                if (event.repeat) event.preventDefault();
                else press.current = checks ?? null;
              }}
              onClick={() => {
                const pressed = press.current;
                press.current = null;
                if (!review.approved && (!pressed || pressed === checks)) onKeep(quote);
              }}>
              {review.approved ? 'Quoted text kept' : 'Keep quoted text'}
            </HeldControl>
          )}
        </div>
      )}
      <div className="composer-quote-text" title={quote.text} data-testid="composer-quote-preview"
        tabIndex={review ? 0 : undefined}>
        {quote.text}
      </div>
    </>
  );
}

function ComposerImpl({
  attachFileRef,
  onBeginPathRead,
  attachReferenceRef,
  fileMentionRef,
  quickMentionField,
  fileMentionOwner,
  editorOwner,
  draftEditing,
  viewport,
  composeTarget,
  ownsDictation,
  ownsFileLookup,
  mcpSkillSignal,
  sessionId,
  value,
  onChange,
  busy,
  cancelling,
  statusText,
  goalIndicator,
  todoIndicator,
  canSend: sendAllowed,
  locked,
  keepFocusWhileLocked = false,
  refreshInput,
  lockedPlaceholder,
  lockedStatus,
  focusSignal,
  commands,
  files,
  openFileTabs,
  skills,
  sessions,
  sessionMentionCurrent,
  projectMentions,
  mode,
  agents = [],
  agent = 'build',
  onAgent = () => {},
  agentPending = false,
  selectionBlocked,
  selectionBusy = busy,
  selectionRevision,
  modePending = false,
  onEnableEditing,
  enableEditingDisabled = false,
  cycleAgentHint = '',
  accessMode,
  onAccessMode,
  workspaceAccessLabel,
  workspaceAccessBlocked,
  onWorkspaceAccess,
  modelId,
  modelFallback,
  models,
  modelBusy,
  modelPickerOpen,
  onOpenModelPicker,
  fastArmed,
  fastBlocked,
  onToggleFast,
  promptHistory,
  editFirstQueued,
  sessionFindOpen = false,
  historyCount,
  historyCursor,
  historySignal,
  onHistoryNavigate,
  reasoningEffort,
  reasoningVariants,
  reasoningPending,
  reasoningDisabled,
  reasoningOwner,
  onReasoningEffort,
  workspacePath,
  projectMenuOpen,
  projectDisabled,
  onOpenProjectMenu,
  worktreeLabel,
  worktreeTitle,
  worktreeActive,
  worktreeMenuOpen,
  worktreeTriggerRef,
  worktreeCommandsAvailable,
  worktreeDisabled,
  onOpenWorktreeMenu,
  onCommand,
  onMenuOpen,
  onSelectedDirectory,
  onAttachError,
  ariaShortcuts,
  keymap = defaultComposerKeys,
  onShell,
  onSend,
  onQueue,
  onHold,
  onQueueFiles,
  holdKey,
  onSteer,
  reviewFirstQueued,
  onBackgroundShells,
  backgroundShellKey,
  backgroundShellLaunch,
  backgroundShellPending,
  backgroundShellShortcut = true,
  followUpBehavior = 'steer',
  queuedCount,
  onCancel,
  showProjectRow = false,
  spellcheck = true,
  hiddenModelIds = NO_HIDDEN_MODELS,
  attachments,
  onAttachmentsChange,
  onBeginAttachmentRead,
  onBeginWorkspaceContext,
  permissionOpen = false,
  localContextEnabled = false,
  media,
  quotes,
  onQuoteComment,
  onRevealReview,
  onRevealSource,
  sourceChecks,
  sourceReviewSignal,
  onKeepSourceQuote,
  quoteCommentLocked = false,
  commentProject,
  onRemoveQuote,
  onClearQuotes,
  mcpPromptHint = null,
}: {
  value: string;
  sessionId?: string | null;
  attachFileRef?: Ref<() => Promise<void>>;
  onBeginPathRead?: () => (AttachmentRead & { reveal(): boolean }) | null;
  attachReferenceRef?: Ref<ReferenceCommand>;
  fileMentionRef?: Ref<(path: string) => FileMentionTarget | null>;
  quickMentionField?: Ref<() => HTMLTextAreaElement | null>;
  fileMentionOwner?: string | null;
  /** The browser's native undo stack belongs to this draft alone. */
  editorOwner?: number;
  draftEditing?: DraftEditing;
  viewport?: ComposerViewport;
  composeTarget?: Ref<ComposeTarget>;
  /** Issued only to a primary prompt. Changes on every owner or input revision. */
  ownsDictation?: () => boolean;
  /** Only for workspace file names. All edits and reads remain menu-bound. */
  ownsFileLookup?: () => boolean;
  /** Only main, active chat editors may request the native MCP listing. */
  mcpSkillSignal?: number;
  onChange: (next: string, media?: MediaChange, directory?: DirectoryEdit) => void;
  busy: boolean;
  cancelling: boolean;
  statusText: string;
  goalIndicator?: ReactNode;
  todoIndicator?: ReactNode;
  canSend: boolean;
  locked: boolean;
  /** Preserve the already-focused prompt and caret during a temporary refresh. */
  keepFocusWhileLocked?: boolean;
  /** Direct typing in the foreground prompt while all actions stay locked. */
  refreshInput?: (input: string) => void;
  /**
   * T56: placeholder while the composer is locked (for example while another
   * session's turn is running in the background). Falls back to the normal
   * idle/busy placeholder.
   */
  lockedPlaceholder?: string;
  /** T56: status text shown in the footer while locked. */
  lockedStatus?: string;
  focusSignal: number;
  /** The saved runtime mode, independent of the per-chat access preference. */
  mode: AgentMode;
  /** T60: effective access mode of the displayed chat (Ask / Accept edits / Accept all). */
  accessMode: AccessMode;
  /** T60: change the displayed chat's access mode (persisted per chat by App). */
  onAccessMode: (next: AccessMode) => void;
  workspaceAccessLabel?: string;
  workspaceAccessBlocked?: string;
  onWorkspaceAccess?: () => void;
  modelId: string;
  modelFallback?: boolean;
  models: readonly ModelDto[];
  /** True while `set_model` is rebuilding the runtime. */
  modelBusy: boolean;
  /** True while the App-owned searchable model picker dialog is open. */
  modelPickerOpen: boolean;
  /** Open the searchable model picker dialog (composer model button click). */
  onOpenModelPicker: () => void;
  /** Only a host-advertised model offers the one-turn speed control. */
  fastArmed?: boolean;
  fastBlocked?: string;
  onToggleFast?: () => void;
  /** Primary editor only. Search never changes the saved draft until an explicit pick. */
  promptHistory?: PromptHistorySource;
  editFirstQueued?: FirstQueuedEdit;
  /** While open, transcript Find owns Ctrl+G even if the prompt has focus. */
  sessionFindOpen?: boolean;
  /** Number of sent prompts available for ArrowUp/ArrowDown recall. */
  historyCount: number;
  /** History cursor from the App: `null` = in-progress draft, 0 = newest prompt. */
  historyCursor: number | null;
  /** Bumped only on real history recall/restore, so typing never yanks the caret. */
  historySignal: number;
  /** Walk prompt history older/newer; the App swaps the draft and resets the caret. */
  onHistoryNavigate: (direction: HistoryDirection) => void;
  /** Current reasoning variant for the active model (T6.1); null = Default. */
  reasoningEffort: ReasoningEffort | null;
  /** Selectable variants for the active model, `Default` first. */
  reasoningVariants: readonly ReasoningVariant[];
  /** True while `set_reasoning_effort` is rebuilding the runtime. */
  reasoningPending: boolean;
  reasoningDisabled?: boolean;
  /** Close any old dropdown when a new chat owns the same model. */
  reasoningOwner?: string;
  onReasoningEffort: (effort: ReasoningEffort | null) => void;
  workspacePath: string;
  /** True while the shared recent-project menu is open. */
  projectMenuOpen: boolean;
  projectDisabled: boolean;
  /** Open the shared recent-project menu anchored to the project button. */
  onOpenProjectMenu: (anchor: HTMLElement) => void;
  /** T37: compact location-control label (`Worktrees` or the current worktree name). */
  worktreeLabel: string;
  /** Full tooltip for the worktree control (branch/path or repository context). */
  worktreeTitle: string;
  /** True when the active workspace is a linked worktree. */
  worktreeActive: boolean;
  /** True while the App-owned worktree picker is open. */
  worktreeMenuOpen: boolean;
  worktreeTriggerRef?: Ref<HTMLButtonElement>;
  worktreeCommandsAvailable?: boolean;
  /** True while switching/opening is unavailable. */
  worktreeDisabled: boolean;
  /** Open the worktree picker anchored to the worktree button. */
  onOpenWorktreeMenu: (anchor: HTMLElement) => void;
  /** Desktop command list (built-ins merged with custom `.opencode/commands`). */
  commands: readonly ComposerCommand[];
  /** Workspace-relative files offered for `@` context mentions. */
  files: readonly string[];
  /** Path hints belonging to this composer. No file content or permissions. */
  openFileTabs?: FileTabs;
  /** Loaded agent skills offered for `@` mentions (T33); empty when none exist. */
  skills: readonly ComposerSkill[];
  /**
   * Recent top-level sessions across visible projects offered for `@` mentions
   * (T44; from the cross-workspace Home overview, filtered by App). The active
   * thread and archived/hidden/pending-delete threads are never passed.
   */
  sessions: readonly HomeSession[] | (() => readonly HomeSession[]);
  sessionMentionCurrent?: (row: HomeSession) => boolean;
  projectMentions?: ProjectMentions;
  /**
   * T65: available custom primary agents. The implicit Build choice remains
   * reachable when the saved custom agent disappeared.
   */
  agents?: readonly AgentOption[];
  /** T65: current primary agent id (`build` or a custom primary agent name). */
  agent?: string;
  /**
   * T65: select the current chat's agent. App performs the backend selection
   * (idle-only) and shows the busy/Explore toast when refused.
   */
  onAgent?: (agentId: string) => boolean | void;
  selectionBlocked?: string;
  selectionBusy?: boolean;
  selectionRevision?: number;
  /** T65: true while `set_agent` is in flight (disables the picker). */
  agentPending?: boolean;
  /** True while enabling edits in this Plan session. */
  modePending?: boolean;
  onEnableEditing?: () => void;
  enableEditingDisabled?: boolean;
  /** T65: effective `⌘.` hint for the tooltip ('' when unbound). */
  cycleAgentHint?: string;
  onCommand: (command: ComposerCommand) => void;
  /** Called when a popup opens so the host can refresh workspace files and skills. */
  onMenuOpen?: () => void;
  /** Explain a blocked /cd without invoking any send or navigation action. */
  onSelectedDirectory?: (field: HTMLTextAreaElement) => void;
  /** Surface an attach failure (outside workspace, unreadable file) as a toast. */
  onAttachError: (message: string) => void;
  /** T50: effective `aria-keyshortcuts` per editable action (unbound omitted). */
  ariaShortcuts?: ShortcutAria;
  keymap?: EffectiveKeymap;
  onShell?: () => boolean;
  onSend: (source?: DirectSubmit) => void;
  /** Queue the current draft as a follow-up (busy Enter / Alt+Enter / Queue). */
  onQueue: (intent?: QueueIntent) => void;
  /** Window-only, manual review. This never submits or joins the text queue. */
  onHold?: () => void;
  onQueueFiles?: () => void;
  holdKey?: string;
  /**
   * T55: steer the running turn with the current draft (busy Enter under the
   * default Steer preference, or Alt+Enter under the Queue preference).
   */
  onSteer: (intent?: 'in-place') => void;
  reviewFirstQueued?: RefObject<ReviewFirstQueued | null>;
  /** Present only while the displayed turn owns a transferable shell. */
  onBackgroundShells?: () => void;
  backgroundShellKey?: string;
  backgroundShellLaunch?: number | null;
  backgroundShellPending?: boolean;
  backgroundShellShortcut?: boolean;
  /**
   * T55: Follow-up behavior preference — what Enter does while a turn runs
   * (`steer`, the default, or `queue`). Alt+Enter always does the other one.
   */
  followUpBehavior?: FollowUpBehavior;
  /** Number of prompts already queued for the active session (T23). */
  queuedCount: number;
  onCancel: () => void;
  /** Show the OpenCode project/path row under the composer (new-thread drafts only). */
  showProjectRow?: boolean;
  /** Composer textarea spellcheck (Preferences → Spellcheck, default ON). */
  spellcheck?: boolean;
  /** Model ids hidden in Settings → Models, including the informational list. */
  hiddenModelIds?: readonly string[];
  /** Staged media and text context stay in memory for this chat only. */
  attachments: readonly PendingAttachment[];
  /** Replace the staged attachment list (remove, picker, paste, drop, send-clear). */
  onAttachmentsChange: (next: PendingAttachment[]) => void;
  onBeginAttachmentRead?: (context?: boolean) => AttachmentRead | null;
  onBeginWorkspaceContext?: () => WorkspaceContextRead | null;
  permissionOpen?: boolean;
  localContextEnabled?: boolean;
  media?: MediaReview;
  /** T46: quote cards attached to this composer (in-memory, per session). */
  quotes: readonly MessageQuote[];
  onQuoteComment?: (quote: MessageQuote, action: QuoteCommentAction) => boolean;
  sourceChecks?: SourceQuoteChecks;
  sourceReviewSignal?: number;
  onKeepSourceQuote?: (quote: MessageQuote) => void;
  onRevealReview?: RevealQuote;
  onRevealSource?: RevealQuote;
  quoteCommentLocked?: boolean;
  commentProject?: CommentProject;
  /** Remove one quote card by id. */
  onRemoveQuote: (id: string) => void;
  /** Remove every quote card (Clear all). */
  onClearQuotes: () => void;
  /**
   * T57: inline helper for an active MCP prompt command draft: prompt name,
   * usage line and a positional-argument validation error (null when valid).
   */
  mcpPromptHint?: {
    title: string;
    usage: string;
    error: string | null;
  } | null;
}) {
  const modelLabel = modelDisplayLabel(models, modelId);
  const editorKey = editorOwner ?? JSON.stringify([workspacePath, sessionId, fileMentionOwner]);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const popupRef = useRef<HTMLDivElement>(null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const plusRef = useRef<HTMLButtonElement>(null);
  // After an explicit blocked send, expose the first pending decision even
  // when it is the last of several long quotes. Never move editor focus.
  const reviewShown = useRef(sourceReviewSignal);
  useLayoutEffect(() => {
    if (reviewShown.current === sourceReviewSignal) return;
    reviewShown.current = sourceReviewSignal;
    const item = wrapRef.current?.querySelector<HTMLElement>('.composer-quote-review[data-review-needed]');
    if (!item) return;
    const target = item.querySelector('button') ?? item;
    revealInComposer(item.closest('.composer-quotes'), target);
    revealInComposer(item.closest('.composer-staged'), target);
  }, [sourceReviewSignal]);
  const [plusOpen, setPlusOpen] = useState(false);
  const [plusBusy, setPlusBusy] = useState<PlusMenuAction | null>(null);
  const [reference, setReference] = useState<{ read: AttachmentRead; anchor: HTMLElement | null } | null>(null);
  const referenceRead = reference?.read;
  const [workspaceReview, setWorkspaceReview] = useState<WorkspaceReview | null>(null);
  const reviewButton = useRef<HTMLButtonElement>(null);
  const filePress = useRef<object | null>(null);
  const reviewPress = useRef<{ request: object; path: string } | null>(null);
  const referenceFocus = useRef<HTMLElement | null>(null);
  const [attachmentBusy, setAttachmentBusy] = useState<'image' | 'document' | 'recording' | 'context' | null>(null);
  const previewId = useId();
  const holdHint = useId();
  const [preview, setPreview] = useState<{ id: string; button: HTMLButtonElement } | null>(null);
  const previewFile = preview && attachments.find((file) => file.id === preview.id);
  useLayoutEffect(() => {
    if (preview && !previewFile) setPreview(null);
  }, [preview, previewFile]);
  function closePreview() {
    setPreview(null);
    if (preview?.button.isConnected) preview.button.focus({ preventScroll: true });
  }
  const [dragActive, setDragActive] = useState(false);
  const dragDepthRef = useRef(0);
  const attachmentIdRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const pdfInputRef = useRef<HTMLInputElement>(null);
  // Latest staged attachments for async picker/reader callbacks (avoids stale
  // closures when the user stages while a read is in flight).
  const attachmentsRef = useRef(attachments);
  attachmentsRef.current = attachments;
  const choices = useMemo(() => attachmentChoices(attachments), [attachments]);
  const hasMarks = attachments.some((file) => file.mentions?.length);
  const [composing, setComposing] = useState(false);
  const directoryBefore = useRef<(DirectoryEdit & { direction?: MediaSelection['direction'] }) | null>(null);
  const beforeInput = useRef<{
    value: string; start: number; end: number; direction?: MediaSelection['direction'];
  } | null>(null);
  const pathEnter = useRef(false);
  const mentionMove = useRef<{
    key: string; field: HTMLTextAreaElement; owner: object; start: number; end: number;
  } | null>(null);
  const mediaEdit = useRef<{
    operation: MediaEdit; before: MediaSelection; applied: boolean; plain: boolean; kind: 'native' | 'path' | 'fallback';
  } | null>(null);
  const [attachmentHistory] = useState(() => new AttachmentHistory());
  const restoreSelection = useRef<{
    files: readonly PendingAttachment[]; text: string; selection?: MediaSelection;
  } | null>(null);
  useLayoutEffect(() => {
    if (historyCursor !== null) attachmentHistory.clear();
    else attachmentHistory.check(value, attachments);
    const pending = restoreSelection.current;
    restoreSelection.current = null;
    const field = textareaRef.current;
    if (!pending?.selection || !field || document.activeElement !== field || field.value !== pending.text ||
        pending.files !== attachments || historyCursor !== null) return;
    const { start, end, direction } = pending.selection;
    field.setSelectionRange(start, end, direction);
    setCaret(start);
  }, [attachments, value, historyCursor, attachmentHistory]);
  useLayoutEffect(() => {
    const field = textareaRef.current;
    if (!field) return;
    function capture(event: Event) {
      if (!field || mediaEdit.current) return;
      const type = (event as InputEvent).inputType;
      const prior = directoryBefore.current;
      const insertion = event.type === 'paste' ? 'insertFromPaste' : event.type === 'drop' ? 'insertFromDrop' : null;
      // Some WebViews report a menu paste as insertText. Remember its
      // origin through beforeinput and take the actual replacement range.
      directoryBefore.current = {
        before: field.value,
        inputType: insertion ?? (prior?.inputType === 'insertFromPaste' || prior?.inputType === 'insertFromDrop' ||
          prior?.inputType.startsWith('history')
          ? prior.inputType : type || ''),
        selection: { start: field.selectionStart, end: field.selectionEnd },
        direction: field.selectionDirection,
      };
      if (insertion) return;
      if (type === 'historyUndo') attachmentHistory.observeUndo(field.value);
      const trackSelection = attachmentHistory.tracksPath();
      if (!hasMarks && !trackSelection) return;
      // Browser history edits are unrelated to the current selection.
      beforeInput.current = type === 'historyUndo' || type === 'historyRedo' ? null : {
        value: field.value, start: field.selectionStart, end: field.selectionEnd,
        direction: trackSelection ? field.selectionDirection : undefined,
      };
    }
    field.addEventListener('beforeinput', capture);
    field.addEventListener('paste', capture);
    field.addEventListener('drop', capture);
    return () => {
      field.removeEventListener('beforeinput', capture);
      field.removeEventListener('paste', capture);
      field.removeEventListener('drop', capture);
      directoryBefore.current = null;
      beforeInput.current = null;
    };
  }, [hasMarks, sessionId, workspacePath, fileMentionOwner, editorKey, attachmentHistory]);
  useLayoutEffect(() => () => attachmentHistory.clear(), [fileMentionOwner, attachmentHistory]);
  const queueErrors = attachments.every(isPendingImage) ? IMAGE_ERRORS : ATTACHMENT_ERRORS;
  const [accessOpen, setAccessOpen] = useState(false);
  const [menuPosition, setMenuPosition] = useState<CSSProperties>({});
  const accessRef = useRef<HTMLDivElement>(null);
  // T65: custom primary agent picker and explicit return to Build.
  const [agentOpen, setAgentOpen] = useState(false);
  const agentRef = useRef<HTMLDivElement>(null);
  const agentTriggerRef = useRef<HTMLButtonElement>(null);
  const agentMenuId = useId();
  const accessTriggerRef = useRef<HTMLButtonElement>(null);
  const accessMenuId = useId();
  const listId = useId();
  const mediaId = useId();
  const appliedSignal = useRef(-1);
  const pendingCaret = useRef<number | null>(null);
  const mounted = useRef<{
    viewport?: ComposerViewport;
    saved?: ReturnType<ComposerViewport['take']>;
  } | null>(null);
  // Save while the outgoing field still has its scroll range. On a verified
  // first send the new viewport is bound to the original, still-live field.
  const bindEditor = useCallback((field: HTMLTextAreaElement | null) => {
    if (!field) return;
    textareaRef.current = field;
    mounted.current = { viewport, saved: viewport?.take(field) };
    return () => {
      viewport?.remember(field);
      mounted.current = null;
      textareaRef.current = null;
      pendingCaret.current = null;
    };
  }, [viewport]);
  const typingOnly = locked && keepFocusWhileLocked && !!refreshInput;
  useLayoutEffect(() => {
    const field = textareaRef.current;
    if (!typingOnly || !field) return;
    directoryBefore.current = beforeInput.current = null;
    const filter = (event: Event) => {
      if (!refreshTextInput((event as InputEvent).inputType)) event.preventDefault();
    };
    field.addEventListener('beforeinput', filter);
    return () => field.removeEventListener('beforeinput', filter);
  }, [typingOnly, editorKey]);

  const [caret, setCaret] = useState(value.length);
  const [dismissed, setDismissed] = useState(false);
  const [popupChoice, setPopupChoice] = useState<PopupChoice | null>(null);
  const popupPointer = useRef<{ x: number; y: number } | null>(null);
  const catalogPress = useRef<{ owner: object; row: Element; id: string; text: string } | null>(null);
  // Height budget for the popup: at most 440px, but never taller than the space
  // above the composer in the current viewport (e.g. 940×640 empty state), so
  // a 13-row slash list scrolls inside the popup instead of clipping off-screen.
  const [popupMaxHeight, setPopupMaxHeight] = useState(440);
  const visibleModels = useMemo(
    () => models.filter((model) => !hiddenModelIds.includes(model.id)),
    [models, hiddenModelIds],
  );
  const projectName = workspaceBasename(workspacePath);
  // T46: quotes never make a composer sendable on their own — the pre-existing
  // text-or-image rule (shared pure helper, unit-tested) still decides Send,
  // Enter and Queue. With quotes and no prompt text the placeholder asks for a
  // question instead.
  const editingComment = editingQuoteComment(quotes);
  // WebKit can group several native edits in a single Undo. Let the user
  // reverse just this insertion while the exact draft and caret still match.
  const [dictated, setDictated] = useState<{ files: readonly PendingAttachment[]; caret: number } | null>(null);
  const dictation = useDictation(textareaRef, workspacePath, sessionId, value,
    isTauri() && !locked && !editingComment && !composing && !attachmentBusy && !plusBusy &&
      !agentOpen && !accessOpen && !dragActive && !cancelling ? ownsDictation : undefined,
    (field, range, text) => {
      // One native edit, including padding. Keep untouched links and the
      // original selection in the same history transaction as the draft.
      const next = value.slice(0, range.start) + text + value.slice(range.end);
      const caret = range.start + text.length;
      const files = moveAttachmentMarks(attachments, value, next, range);
      applyMediaEdit(field, {
        value: next, replace: range, text, attachments: files,
        selection: { start: caret, end: caret },
      });
      if (attachmentHistory.lastNative(next, files)) setDictated({ files, caret });
    });
  const canUndoDictation = dictated && dictated.files === attachments && dictation.available &&
    !dictation.status && !plusOpen && historyCursor === null;
  useLayoutEffect(() => {
    if (!dictated) return;
    const field = textareaRef.current;
    const clear = () => setDictated(null);
    if (!field || !canUndoDictation || !ownsDictation?.() ||
        !attachmentHistory.lastNative(value, attachments)) return clear();
    const moved = () => {
      if (field.selectionStart !== dictated.caret || field.selectionEnd !== dictated.caret) clear();
    };
    field.addEventListener('select', moved);
    field.addEventListener('beforeinput', clear);
    return () => {
      field.removeEventListener('select', moved);
      field.removeEventListener('beforeinput', clear);
    };
  }, [canUndoDictation, dictated, ownsDictation, attachmentHistory, value, attachments]);
  const canSend = sendAllowed && !editingComment && !dictation.recording;
  const hasText = !editingComment && !dictation.recording && hasSendablePrompt(value, attachments.length);
  const hasQuotes = quotes.length > 0;
  const quoteWaitingForPrompt = hasQuotes && value.trim().length === 0;
  // T55: the busy Enter behavior follows the Follow-up behavior preference.
  const steerBehavior = followUpBehavior !== 'queue';
  const keys = useMemo(() => composerKeyHints(keymap, steerBehavior), [keymap, steerBehavior]);
  const placeholder =
    locked && lockedPlaceholder !== undefined
      ? lockedPlaceholder
      : busy
        ? attachments.length > 0
          ? (steerBehavior ? queueErrors.steer : queueErrors.busy).replace(/\.$/, '…')
          : quoteWaitingForPrompt
            ? steerBehavior
              ? COMPOSER_QUOTE_STEER_PLACEHOLDER
              : COMPOSER_QUOTE_QUEUE_PLACEHOLDER
            : steerBehavior
              ? COMPOSER_STEER_PLACEHOLDER
              : COMPOSER_QUEUE_PLACEHOLDER
        : quoteWaitingForPrompt
          ? COMPOSER_QUOTE_PLACEHOLDER
          : COMPOSER_PLACEHOLDER;
  const queueFull = queuedCount >= MAX_QUEUE_ITEMS;

  // Both menus stay inside the composer for the frame's inert and dismissal
  // guards. A long agent list scrolls independently of the current draft.
  useLayoutEffect(() => {
    if (!accessOpen && !agentOpen) return;
    const trigger = agentOpen ? agentTriggerRef.current : accessTriggerRef.current;
    if (!trigger) return;
    const place = () => {
      if (!trigger.isConnected) return;
      setMenuPosition(placeComposerMenu(trigger, agentOpen
        ? { preferredWidth: 304, estimatedHeight: 300 }
        : { align: 'end', preferredWidth: 292, estimatedHeight: 250 }, 'frame'));
    };
    place();
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(place) : null;
    observer?.observe(trigger.closest('.composer-card') ?? trigger);
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [accessOpen, agentOpen, busy]);

  // Close the access-mode menu on outside interaction; a locked composer
  // (viewing another session / resync) or an Explore session dismisses it too.
  useEffect(() => {
    if (!accessOpen) return;
    const dismiss = (event: Event) => {
      if (event.target instanceof Node && accessRef.current?.contains(event.target)) return;
      setAccessOpen(false);
    };
    document.addEventListener('pointerdown', dismiss, true);
    return () => document.removeEventListener('pointerdown', dismiss, true);
  }, [accessOpen]);
  useEffect(() => {
    if (locked || mode === 'explore') setAccessOpen(false);
  }, [locked, mode]);
  // T65: close the agent picker on outside interaction; busy, Explore, locked,
  // pending or a hidden list also dismiss it (the trigger is disabled then).
  useEffect(() => {
    if (!agentOpen) return;
    const dismiss = (event: Event) => {
      if (event.target instanceof Node && agentRef.current?.contains(event.target)) return;
      setAgentOpen(false);
    };
    document.addEventListener('pointerdown', dismiss, true);
    return () => document.removeEventListener('pointerdown', dismiss, true);
  }, [agentOpen]);
  const mentionAgents = useMemo(() => offeredAgents(agents), [agents]);
  const agentMissing = !agentAvailable(agent, agents);
  const showAgents = agentMissing || mentionAgents.length > 0;
  const agentPickerDisabled =
    !!selectionBlocked ||
    locked ||
    selectionBusy ||
    cancelling ||
    mode === 'explore' ||
    modelBusy ||
    agentPending ||
    modePending ||
    modelPickerOpen ||
    !showAgents;
  useEffect(() => {
    if (agentPickerDisabled) setAgentOpen(false);
  }, [agentPickerDisabled]);
  useEffect(() => setAgentOpen(false), [selectionRevision]);
  const agentOptions = useMemo(
    () => [
      {
        id: 'build',
        label: 'Build',
        description: 'Default agentic agent — full toolset and access modes',
        badge: 'Default',
      },
      ...mentionAgents.map((option) => ({
        id: option.name,
        label: option.name,
        description: option.description,
        badge: agentModelBadge(option, models),
      })),
    ],
    [mentionAgents, models],
  );
  const agentLabel = agentDisplayName(agent, agents);
  const agentDisabledTitle =
    selectionBusy || cancelling
      ? 'Finish the running turn before switching agents.'
      : mode === 'explore'
        ? 'Explore sessions run read-only'
        : locked
          ? 'The workspace is busy'
          : agentPending
            ? 'Switching agent…'
            : modelBusy
              ? 'Wait for the model switch to finish'
              : modePending
                ? 'Switching mode…'
                : undefined;
  const agentTitle =
    agentDisabledTitle ?? selectionBlocked ?? (agentMissing ? UNAVAILABLE_AGENT :
      `${agentLabel} agent${cycleAgentHint ? ` · Switch agent (${cycleAgentHint})` : ' · Switch agent'}`);

  // Opening the App-owned model picker (mod+k / mod+' / `/model` / palette /
  // composer button) owns the screen, so close the slash/@ popup and the "+"
  // and access menus instead of stacking popovers behind the modal dialog.
  useEffect(() => {
    if (!modelPickerOpen) return;
    setDismissed(true);
    setPlusOpen(false);
    setAccessOpen(false);
    setAgentOpen(false);
  }, [modelPickerOpen]);

  const setup = useMemo(() => setupCommand(value), [value]);
  const aside = sideCommand(value) !== null;
  const goal = goalCommand(value) !== null;
  const turn = useMemo(() => {
    const name = turnCommand(value);
    return name && commands.some(command => command.builtin && command.name === name) ? name : null;
  }, [value, commands]);
  const review = goal ? 'Manage goal' : aside ? 'Review side question'
    : turn === 'undo' ? 'Review last turn' : turn === 'redo' ? 'Review Redo' : null;
  const local = !!setup || !!review;
  const draftInfo = useMemo(() => local ? null : longDraft(value), [value, local]);
  const sizeId = useId();
  const fallbackId = modelFallback ? sizeId + '-model-fallback' : undefined;
  const pasteOwner = useMemo(() => ({}), [fileMentionOwner, workspacePath, sessionId]);
  const pasteShortcut = useMemo(() => !Object.keys(keymap.byChord).some(
    chord => chord === 'Mod+Shift+V' || chord.startsWith('Mod+Shift+V '),
  ), [keymap]);
  const { historyKeys, editQueuedKey } = useMemo(() => {
    const strokes = new Set(Object.keys(keymap.byChord).flatMap(binding => binding.split(' ')));
    return {
      historyKeys: { undoShortcut: !strokes.has('Mod+Z'), redoShortcut: !strokes.has(keymap.isMac ? 'Mod+Shift+Z' : 'Mod+Y') },
      editQueuedKey: !strokes.has('Mod+ArrowUp'),
    };
  }, [keymap]);
  const pasteReceipt = useMemo(() => ({}), [pasteOwner, editorKey, ownsDictation, historySignal, pasteShortcut]);
  const [expandedOwner, setExpandedOwner] = useState<object | null>(null);
  const compact = !!draftInfo && expandedOwner !== pasteOwner;
  useLayoutEffect(() => {
    if ((!draftInfo && historyCursor === null) || expandedOwner !== pasteOwner) setExpandedOwner(null);
  }, [!!draftInfo, expandedOwner, pasteOwner, historyCursor]);
  const contextEnabled = localContextEnabled && !!workspacePath && !locked && !composing && !editingComment &&
    !local && !attachmentBusy && !plusBusy && attachments.length < MAX_ATTACHMENT_COUNT;
  const canCompleteDirectory = /^\/cd[ \t]/i.test(value) && commands.some(c => c.builtin && c.name === 'cd');
  // A newly loaded custom /cd may shadow the builtin while its directory
  // menu is open. Keep a reviewed query guarded even when no rows remain.
  const directoryQuery = canCompleteDirectory || (popupChoice?.kind === 'directory' && popupChoice.value === value);
  const trigger = useMemo(() => {
    if (historyCursor !== null || dismissed || composing || locked || (setup && !setup.bare) ||
        (aside && value.toLowerCase() !== '/btw' && value.toLowerCase() !== '/side') ||
        (goal && value.toLowerCase() !== '/goal')) return null;
    if (directoryQuery) {
      const query = directoryArgument(value);
      if (query == null || !workspacePath || /[\r\n]/.test(value)) return null;
      return { kind: 'directory' as const, query, start: 0, end: value.length };
    }
    return detectComposerTrigger(value, caret);
  }, [value, caret, historyCursor, dismissed, composing, locked, directoryQuery, workspacePath, setup, aside, goal]);

  const completingDirectory = trigger?.kind === 'directory';
  const directories = useMemo(() => completingDirectory && canCompleteDirectory ? indexedDirectories(files) : [],
    [completingDirectory, canCompleteDirectory, files]);

  // Only mention-safe skill ids (no whitespace, no leading `@`) can be inserted
  // as one `@<id>` token; others stay available to the model via the prompt
  // listing + `skill` tool but are not offered as mention rows.
  const localSkills = useMemo(
    () => skills.filter((skill) => isMentionableSkillId(skill.id)),
    [skills],
  );
  const mentioning = trigger?.kind === 'mention';
  const exactSession = mentioning ? sessionQueryId(trigger.query) : null;
  const searchOwner = useMemo(() => ({}), [pasteOwner, historySignal]);
  const openPaths = useMemo(() => mentioning ? composerOpenFiles(workspacePath, sessionId ?? null, openFileTabs) : [],
    [mentioning, workspacePath, sessionId, openFileTabs]);
  const sample = useMemo(() => mentioning ?
    composerSample(workspacePath, openPaths.length ? [...openPaths, ...files] : files) : [],
    [mentioning, workspacePath, files, openPaths]);
  // A literal # in an existing menu path wins over parsing a range. Such
  // files remain plain mentions and never expose the read action.
  const hash = mentioning ? trigger.query.indexOf('#') : -1;
  const literal = mentioning && hash >= 0 && filterWorkspaceFiles(sample, trigger.query).some(path => path.includes('#'));
  // App supplies the same live draft revision guard for dictation.
  const currentPrompt = localContextEnabled && !local && !editingComment && !dictation.recording &&
    !attachmentBusy && !plusBusy && !preview && !plusOpen && !agentOpen && !accessOpen
    ? ownsDictation : undefined;
  const mcpSkills = useMcpSkillMentions({
    field: textareaRef, workspace: workspacePath, owner: searchOwner, value, caret, agent, model: modelId,
    current: currentPrompt, signal: mcpSkillSignal,
    start: mentioning && !exactSession && !agentPending && !modelBusy && !modePending && !modelPickerOpen
      ? trigger.start : undefined,
  });
  const mentionSkills = useMemo(() => {
    if (!mcpSkills.rows.length) return localSkills;
    const ids = new Set(localSkills.map(skill => skill.id));
    return [...localSkills, ...mcpSkills.rows.filter(skill => !ids.has(skill.id) &&
      !(skill.server === 'skill' && ids.has(skill.id.slice('skill:'.length))))];
  }, [localSkills, mcpSkills.rows]);
  const fileSearch = useComposerFiles({
    field: textareaRef, workspace: workspacePath, owner: searchOwner, current: currentPrompt,
    lookupCurrent: ownsFileLookup, trigger: mentioning && !literal && !exactSession ? trigger : null,
  });
  // After success the fresh query replaces the small menu sample. A removed
  // match must not be reintroduced by an older list or by a late response.
  const mentionFiles = fileSearch.paths ?? sample;
  // T44: only top-level sessions with a valid UUID can be one `@session:` token.
  // Archived/hidden/pending-delete/active filtering is done by App.
  const retired = popupChoice?.retiredSession;
  const mentionSessions = useMemo(() => {
    if (!mentioning || (exactSession && exactSession === sessionId)) return [];
    const rows = typeof sessions === 'function' ? sessions() : sessions;
    if (retired) return rows.filter(row => row.id !== retired);
    if (exactSession || typeof sessions === 'function') return rows;
    return rows.filter(row => row.parent_id === null && isMentionableSessionId(row.id));
  }, [mentioning, sessions, exactSession, sessionId, retired]);

  // Catalog suggestions are local text edits in an ordinary chat draft.
  // They cannot complete paths, file ranges, attachment marks or commands.
  const catalogOpen = mentioning && !!currentPrompt && !exactSession && hash < 0 &&
    !agentPending && !modePending && !modelBusy && !modelPickerOpen && !cancelling &&
    !projectMenuOpen && !worktreeMenuOpen && !permissionOpen && !sessionFindOpen &&
    !workspaceReview && !referenceRead && !dragActive && !/^\s*[\/!]/.test(value) &&
    (trigger.end === value.length || /\s/.test(value[trigger.end])) &&
    !attachments.some(file => file.mentions?.some(mark => mark.start === trigger.start));
  const catalogOwner = useMemo(() => ({}),
    [pasteReceipt, selectionRevision, modelId, mode, agent, busy, catalogOpen]);
  useLayoutEffect(() => () => { catalogPress.current = null; }, [catalogOwner, trigger]);
  const catalog = useMemo(() => catalogOpen ? modelCatalog(visibleModels) : null, [catalogOpen, visibleModels]);
  const projects = useMemo(() => catalogOpen && projectMentions ? projectCatalog(projectMentions.rows) : [],
    [catalogOpen, projectMentions]);
  const catalogRows = useMemo(() => catalog && trigger
    ? [...catalogMatches(projects, trigger.query), ...catalogMatches(catalog, trigger.query)] : [],
    [projects, catalog, trigger]);

  const items = useMemo<PopupItem[]>(() => {
    if (trigger === null || fileSearch.needsResult) return [];
    if (trigger.kind === 'directory') {
      return filterWorkspaceFiles(directories, trigger.query.replaceAll('\\', '/'))
        .map((path) => ({ kind: 'directory' as const, path }));
    }
    if (trigger.kind === 'slash') {
      return filterCommandPopup(commands, trigger.query, MAX_SLASH_ITEMS).map((command) => ({
        kind: 'command' as const,
        command,
      }));
    }
    const media = exactSession ? [] : matchingAttachments(choices, trigger.query)
      .map((choice) => ({ kind: 'attachment' as const, choice }));
    return [...media, ...buildMentionItems(
      mentionFiles,
      mentionSkills,
      mentionSessions,
      trigger.query,
      {
        skills: MAX_SKILL_ITEMS,
        agents: MAX_AGENT_ITEMS,
        sessions: MAX_SESSION_ITEMS,
        files: MAX_COMPOSER_ITEMS,
      },
      mentionAgents,
      fileSearch.query ?? trigger.query,
      openPaths,
    ), ...catalogRows];
  }, [trigger, commands, mentionFiles, fileSearch.query, fileSearch.needsResult, openPaths,
    directories, choices, mentionSkills, mentionAgents, mentionSessions, exactSession, catalogRows]);

  // A file-only popup keeps its original flat list and label.
  const showMentionSections =
    trigger?.kind === 'mention' &&
    (choices.length > 0 || mentionSkills.length > 0 || mentionAgents.length > 0 || mentionSessions.length > 0 || catalogRows.length > 0);
  const mentionGroups = useMemo<MentionGroup[]>(() => {
    if (trigger?.kind !== 'mention' || !showMentionSections) return [];
    return groupMentionItems(items.filter((item): item is MentionItem =>
      item.kind !== 'command' && item.kind !== 'directory'));
  }, [trigger, showMentionSections, items]);

  const triggerKind = trigger?.kind ?? null;
  // Resolve an explicit choice against this render's rows before a fast
  // Enter can use them. Untouched queries still start on the first result.
  const active = popupChoice && trigger
    ? popupChoice.item && (!popupChoice.catalogOwner || popupChoice.catalogOwner === catalogOwner)
      ? reviewedChoiceIndex(items, popupChoice.item) : -1
    : 0;
  const changedChoice = active === -1;
  const scrolled = changedChoice && !!popupChoice?.scrolled;
  const checkingChoice = changedChoice && popupChoice?.item?.kind === 'file' && fileSearch.pending;
  if (popupChoice) {
    // Composition can temporarily replace the token and then cancel. Compare
    // the committed draft and caret span when the popup becomes visible again.
    const newTrigger = popupChoice.kind !== triggerKind || popupChoice.start !== trigger?.start ||
      popupChoice.end !== trigger?.end;
    if (popupChoice.owner !== pasteOwner || popupChoice.historySignal !== historySignal || dismissed ||
        (!composing && (popupChoice.value !== value || (!locked && newTrigger)))) {
      setPopupChoice(null);
    } else if (changedChoice && !checkingChoice && popupChoice.item) {
      // Do not revive a lost choice on a second, later refresh.
      setPopupChoice({ ...popupChoice, item: null });
    }
  }
  function validateSession(row: HomeSession) {
    if (!trigger) return false;
    if (!sessionMentionCurrent || sessionMentionCurrent(row)) return true;
    setPopupChoice({
      owner: pasteOwner, historySignal, value, item: null, retiredSession: row.id,
      kind: trigger.kind, start: trigger.start, end: trigger.end,
    });
    return false;
  }
  // Bind even the default exact hit to the identity that was displayed.
  // A different window may hide the chat without updating this inventory.
  useLayoutEffect(() => {
    const row = items[0];
    if (!exactSession || row?.kind !== 'session' || !validateSession(row.session)) return;
    if (!popupChoice) highlight(0);
    const check = (event: StorageEvent) => {
      if (event.key === null || event.key === SESSION_STATE_STORAGE_KEY) validateSession(row.session);
    };
    window.addEventListener('storage', check);
    return () => window.removeEventListener('storage', check);
  }, [exactSession, popupChoice, items, sessionMentionCurrent]);
  // A catalog refresh must never turn Enter on a remote skill into a
  // different completion or a send, even on the first highlighted row.
  useLayoutEffect(() => {
    const row = items[0];
    if (!popupChoice && row?.kind === 'skill' && row.skill.scope === 'mcp') highlight(0);
    // Bind displayed names too, without cancelling late actionable rows.
    if (!popupChoice && isCatalog(row)) highlight(0, false);
    if (changedChoice) mcpSkills.cancel();
  }, [popupChoice, items, changedChoice]);
  function highlight(index: number, gesture = true) {
    const item = items[index];
    if (!trigger || !item || (popupChoice && active === index)) return;
    if (gesture) mcpSkills.cancel();
    setPopupChoice({
      owner: pasteOwner, historySignal, value, item,
      catalogOwner: isCatalog(item) ? catalogOwner : undefined,
      kind: trigger.kind, start: trigger.start, end: trigger.end,
    });
  }
  // A wheel can move the list before React receives the scroll event. Check
  // again at the point of use, including keyboard review of workspace files.
  function visibleChoice() {
    const row = popupRef.current?.querySelector('[aria-selected="true"]');
    return row?.id === `${listId}-option-${active}` && optionInView(row, true);
  }
  function checkChoice() {
    if (!trigger || changedChoice || !items.length) return false;
    if (visibleChoice()) return true;
    if (document.activeElement === reviewButton.current) textareaRef.current?.focus({ preventScroll: true });
    reviewPress.current = null;
    setPopupChoice({
      owner: pasteOwner, historySignal, value, item: null, scrolled: reviewPath ? 'preview' : 'choice',
      kind: trigger.kind, start: trigger.start, end: trigger.end,
    });
    return false;
  }
  // A mention query that matches nothing shows a non-selectable empty state
  // instead of silently vanishing; slash commands keep their old behavior.
  const invalidRange = mentioning && !items.length && hash > 0 && contextEnabled && isTauri() &&
    trigger.query.length <= 528 && !workspaceMention(trigger.query) &&
    !!composerFileQuery(workspacePath, trigger.query.slice(0, hash));
  const missingSession = !!exactSession && !items.length;
  const skillHint = items.length ? null : mcpSkills.paused
    ? 'Skill search paused. Edit the mention or click after it to search again. Press Esc to keep it as text.'
    : mcpSkills.loading ? 'Checking available skills…' : null;
  const mentionEmpty = !missingSession && !invalidRange && !changedChoice && !fileSearch.hint &&
    !skillHint && mentioning && items.length === 0;
  // An empty scoped lookup still owns the completion keys. A plain @
  // without a search and a dismissed list keep normal submission behavior.
  const noFileMatches = mentionEmpty && fileSearch.paths !== undefined;
  const unresolvedMention = missingSession || invalidRange || noFileMatches || !!skillHint ||
    (!items.length && fileSearch.incomplete);
  const popupOpen = trigger !== null && (items.length > 0 || mentioning || changedChoice);
  const choice = items[active];
  function leaveFileSearch() {
    fileSearch.clear(!choice || choice.kind === 'file' ? 'blur' : undefined);
  }
  const reviewPath = choice?.kind === 'file' && !choice.path.includes('#') && fileSearch.review &&
    fileSearch.paths?.includes(choice.path) && onBeginWorkspaceContext && contextEnabled &&
    historyCursor === null && !busy && !cancelling && !dragActive && !dictation.status &&
    trigger?.kind === 'mention' && (trigger.end === value.length || /\s/.test(value[trigger.end])) &&
    !attachments.some(file => file.mentions?.some(mark => mark.start === trigger.start))
    ? choice.path : null;
  const reviewShortcut = !!reviewPath && !Object.keys(keymap.byChord).some(chord => chord === 'F4' || chord.startsWith('F4 '));
  const changeHint = fileSearch.needsResult ? fileSearch.hint
    : changedChoice && !checkingChoice && !scrolled
    ? items.length ? 'Suggestions changed. Choose again or press Esc to dismiss.'
      : 'Suggestion unavailable. Edit the prompt or press Esc to dismiss.'
    : missingSession ? 'Session unavailable. Press Esc to keep the token as text.'
    : invalidRange ? 'Use #7, #7-12 or #7- for up to 200 lines. Press Esc to keep plain text.'
    : fileSearch.hint ?? skillHint;
  const [historySearch, setHistorySearch] = useState<{
    source: PromptHistorySource; entries: string[]; signal: number;
  } | null>(null);
  const [historyPreview, setHistoryPreview] = useState('');
  const emptyPrompt = historyCursor === null && !value &&
    !locked && !popupOpen && !modelPickerOpen && !plusOpen && !projectMenuOpen && !worktreeMenuOpen &&
    !agentOpen && !accessOpen && !attachmentBusy && !plusBusy && !dragActive && !dictation.status &&
    !cancelling && !quotes.length && !attachments.length && !composing;
  const canSearch = promptHistory && historyCount > 0 && emptyPrompt;
  const searching = canSearch && historySearch?.source === promptHistory && historySearch.signal === focusSignal;
  const queueEdit = useVisibleQueueEdit(emptyPrompt && editQueuedKey && !historySearch && !sessionFindOpen &&
    !permissionOpen && !workspaceReview ? editFirstQueued : undefined);
  useLayoutEffect(() => {
    if (historySearch && !searching) {
      setHistorySearch(null);
      setHistoryPreview('');
    }
  }, [historySearch, searching]);

  function closeHistory(text: string | null, focus: boolean) {
    setHistorySearch(null);
    setHistoryPreview('');
    const field = textareaRef.current;
    if (!searching || !historySearch.source.current() || !editablePrompt(field) || !field.isConnected ||
        field.closest('[inert]') || field.value || reader.current || mediaEdit.current) return;
    if (text && historySearch.entries.includes(text)) {
      attachmentHistory.clear();
      setDismissed(true);
      pendingCaret.current = text.length;
      onChange(text);
    } else if (focus) {
      field.focus({ preventScroll: true });
    }
  }
  useLayoutEffect(() => {
    if (!popupOpen) return;
    const wrap = wrapRef.current;
    if (!wrap) return;
    const viewport = wrap.closest('.new-thread-stage, .workbench-viewport, .content-viewport');
    const place = () => {
      const rect = wrap.getBoundingClientRect();
      const scale = wrap.currentCSSZoom || (wrap.offsetWidth && rect.width / wrap.offsetWidth) || 1;
      // CSS zoom scales client rectangles, but maxHeight and the gap above
      // the field are logical pixels. Keep at least one selectable row.
      const top = Math.max(0, viewport?.getBoundingClientRect().top ?? 0);
      const available = Math.floor((rect.top - top) / scale - 10);
      setPopupMaxHeight(Math.max(40, Math.min(440, available)));
    };
    place();
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(place) : null;
    observer?.observe(wrap);
    if (viewport) observer?.observe(viewport);
    viewport?.addEventListener('scroll', place);
    window.addEventListener('resize', place);
    return () => {
      observer?.disconnect();
      viewport?.removeEventListener('scroll', place);
      window.removeEventListener('resize', place);
    };
  }, [popupOpen, items.length]);

  useLayoutEffect(() => {
    const popup = popupRef.current;
    if (!popup) {
      popupPointer.current = null;
      return;
    }
    if (scrolled) return;
    if (changedChoice) popup.scrollTop = 0;
    else revealInComposer(popup, popup.querySelector('[aria-selected="true"]'));
  }, [popupOpen, active, changedChoice, scrolled, changeHint, triggerKind, trigger?.query, items.length, popupMaxHeight]);

  // The workspace file list is live: refresh it when a popup opens.
  useEffect(() => {
    if (triggerKind === 'slash' || triggerKind === 'mention') onMenuOpen?.();
  }, [triggerKind, onMenuOpen]);

  // Clicking anywhere outside the popup and the input dismisses it; typing
  // (a value change) reopens it.
  useEffect(() => {
    if (!popupOpen) return;
    const dismiss = (event: Event) => {
      const target = event.target;
      if (target instanceof Node) {
        if (popupRef.current?.contains(target) || textareaRef.current?.contains(target) ||
            reviewButton.current?.contains(target)) return;
        // A chip can complete the current @query as well as a popup row.
        if (target instanceof Element && wrapRef.current?.contains(target) &&
            target.closest('.composer-attachment-name')) return;
      }
      setDismissed(true);
    };
    document.addEventListener('pointerdown', dismiss, true);
    return () => document.removeEventListener('pointerdown', dismiss, true);
  }, [popupOpen]);

  const { nativeSize, resize } = useFieldSizing(textareaRef);

  useLayoutEffect(() => {
    resize();
  }, [value, resize, editorKey]);

  useLayoutEffect(() => {
    // A verified new chat can arrive mid-keystroke in a follow-up. Keep
    // the live caret and IME session when its existing editor is retained.
    setComposing(false);
    const field = textareaRef.current;
    if (!mounted.current?.viewport || !field) return;
    const saved = mounted.current.saved;
    const end = field.value.length;
    if (!end) return;
    // Set selection before the offset. The native scrollTop setter clamps to
    // the new viewport even when the editor was resized while away.
    field.setSelectionRange(saved?.start ?? end, saved?.end ?? end, saved?.direction);
    setCaret(saved?.start ?? end);
    field.scrollTop = saved?.top ?? 0;
  }, [editorKey]);

  // Place the caret after an `@` file insertion once React has written the new
  // draft into the textarea.
  useLayoutEffect(() => {
    const textarea = textareaRef.current;
    if (!editablePrompt(textarea) || pendingCaret.current === null) return;
    const position = Math.min(pendingCaret.current, textarea.value.length);
    pendingCaret.current = null;
    textarea.focus();
    textarea.setSelectionRange(position, position);
    setCaret(position);
  }, [value]);

  useEffect(() => {
    const saved = mounted.current?.saved;
    if (mounted.current) mounted.current.saved = undefined;
    if (focusSignal === appliedSignal.current) return;
    appliedSignal.current = focusSignal;
    if (focusSignal > 0) {
      queueMicrotask(() => {
        const textarea = textareaRef.current;
        if (mounted.current?.viewport !== viewport || focusSignal !== appliedSignal.current ||
            !editablePrompt(textarea) || textarea.closest('[inert]') || textarea.dataset.composing) return;
        // T43: the agent question dock owns focus while it is pending. A send's
        // optimistic focus bump is queued before the question event renders the
        // dock, so without this guard it would steal focus from the first option.
        if (document.querySelector('[data-question-dock]') !== null) return;
        textarea.focus(saved ? { preventScroll: true } : undefined);
        const end = textarea.value.length;
        const restore = saved && textarea.value === value ? saved : undefined;
        textarea.setSelectionRange(restore?.start ?? end, restore?.end ?? end, restore?.direction);
        setCaret(restore?.start ?? end);
        setDismissed(false);
        resize();
        if (restore) textarea.scrollTop = restore.top;
      });
    }
  }, [focusSignal, resize, viewport]);

  // A recalled prompt opens at the end, ready for further edits. Restore
  // the parked draft at its original position. Typing exits recall without
  // changing this signal, so it never moves the user's caret.
  // A draft larger than the persistence limit has no saved viewport.
  // Keep only its offset in this editor until recall ends.
  const unsavedPosition = useRef<{ owner: object; length: number; top: number } | null>(null);
  const appliedHistorySignal = useRef(historySignal);
  useLayoutEffect(() => {
    const pending = unsavedPosition.current;
    if (historyCursor === null || pending?.owner !== pasteOwner) unsavedPosition.current = null;
    if (historySignal === appliedHistorySignal.current) return;
    appliedHistorySignal.current = historySignal;
    attachmentHistory.clear();
    const textarea = textareaRef.current;
    // Restoration can run while navigation is pending. Set the position
    // without requesting focus, even if the outgoing editor is disabled.
    if (!textarea || textarea.dataset.composing) return;
    const restoring = historyCursor === null;
    const saved = restoring ? viewport?.take(textarea) : undefined;
    const fallback = restoring && pending?.owner === pasteOwner && pending.length === textarea.value.length
      ? pending : null;
    const position = saved?.start ?? (fallback ? 0 : textarea.value.length);
    textarea.setSelectionRange(position, saved?.end ?? position, saved?.direction);
    setCaret(position);
    setDismissed(false);
    resize();
    if (restoring) textarea.scrollTop = saved?.top ?? fallback?.top ?? 0;
  }, [historySignal, historyCursor, pasteOwner, viewport, resize, attachmentHistory]);

  function syncCaret() {
    const textarea = textareaRef.current;
    if (textarea && textarea.selectionStart !== null) {
      setCaret(textarea.selectionStart);
    }
  }

  function editPrompt(next: string, range?: { start: number; end: number; direction?: MediaSelection['direction'] },
    position?: number, directory?: DirectoryEdit) {
    const moved = hasMarks ? moveAttachmentMarks(attachments, value, next,
      changedRange(value, next, range, position)) : null;
    if (historyCursor === null) {
      const selection = range?.direction && { start: range.start, end: range.end, direction: range.direction };
      attachmentHistory.record({ text: value, files: attachments, selection }, {
        text: next, files: moved ?? attachments,
        selection: selection && position !== undefined ? { start: position, end: position, direction: 'none' } : undefined,
      }, 'typing');
    }
    const media = moved ? { draft: value, source: attachments, next: moved } : undefined;
    if (directory && next.trimStart().startsWith('/')) onChange(next, media, directory);
    else if (media) onChange(next, media);
    else onChange(next);
  }

  function replayMedia(redo: boolean, nativeText?: string) {
    if (locked || composing || reader.current || attachmentBusy || historyCursor !== null ||
        local || editingComment || !editablePrompt(textareaRef.current)) return false;
    const next = attachmentHistory.replay(value, attachments, redo, nativeText);
    if (!next) return false;
    restoreSelection.current = next;
    setDismissed(true);
    onChange(next.text, { draft: value, source: attachments, next: next.files });
    return true;
  }

  function publishMediaEdit() {
    const current = mediaEdit.current;
    if (!current || current.applied) return;
    current.applied = true;
    const edit = current.operation;
    if (value !== edit.value && historyCursor === null) {
      attachmentHistory.record(
        { text: value, files: attachments, selection: current.before },
        { text: edit.value, files: current.plain ? attachments : edit.attachments,
          selection: { ...edit.selection, direction: current.before.direction } },
        current.kind,
      );
    } else attachmentHistory.clear();
    if (current.plain) onChange(edit.value);
    else onChange(edit.value, { draft: value, source: attachments, next: edit.attachments });
  }

  // Make the replacement a single native undo step even for several removed
  // occurrences. Publish the ranges together with the controlled input event.
  function applyMediaEdit(field: HTMLTextAreaElement, edit: MediaEdit, kind: 'native' | 'path' | 'mention' = 'native',
    plain = false) {
    const direction = field.selectionDirection;
    setDismissed(true);
    mediaEdit.current = {
      operation: edit, applied: false, kind: kind === 'mention' ? 'path' : kind,
      plain,
      before: { start: field.selectionStart, end: field.selectionEnd, direction },
    };
    beforeInput.current = null;
    try {
      if (edit.value !== value) {
        if (edit.text) insertFieldText(field, edit.replace, edit.text, () => {
          const pending = mediaEdit.current;
          if (kind === 'mention' && pending && !pending.applied) pending.kind = 'fallback';
        });
        else deleteFieldRange(field, edit.replace);
      }
      // No input event when the user explicitly links an identical token.
      if (field.value === edit.value) publishMediaEdit();
    } finally {
      mediaEdit.current = null;
    }
    if (!field.isConnected || field.value !== edit.value) return;
    field.focus({ preventScroll: true });
    pathEnter.current = kind !== 'native';
    field.setSelectionRange(edit.selection.start, edit.selection.end, direction);
    setCaret(edit.selection.start);
    resize();
  }

  function mentionAttachment(choice: AttachmentChoice, fromMenu = false) {
    const field = textareaRef.current;
    if (locked || composing || local || editingComment || !editablePrompt(field) || !field.isConnected ||
        field.closest('[inert]') || value !== field.value ||
        choices[choice.position - 1]?.attachment !== choice.attachment) return;
    const selection = { start: field.selectionStart, end: field.selectionEnd };
    const query = trigger?.kind === 'mention' && trigger.end === selection.start &&
      selection.start === selection.end ? trigger : null;
    if (fromMenu && !query) return;
    const operation = insertAttachmentMention(value, attachments, choice.attachment.id, query ?? selection);
    if (operation) applyMediaEdit(field, operation);
  }

  function undoDictation() {
    setDictated(null);
    const field = textareaRef.current;
    if (!canUndoDictation || !dictated || !ownsDictation?.() || reader.current || !editablePrompt(field) ||
        field.closest('[inert]') || document.querySelector('[aria-modal="true"]') || field.value !== value ||
        field.selectionStart !== dictated.caret || field.selectionEnd !== dictated.caret) return;
    const previous = attachmentHistory.lastNative(value, attachments);
    if (!previous?.selection) return;
    const { start, end, direction } = previous.selection;
    const text = previous.text.slice(start, end);
    if (value.slice(0, start) + text + value.slice(dictated.caret) !== previous.text) return;
    applyMediaEdit(field, {
      value: previous.text, text, replace: { start, end: dictated.caret },
      attachments: [...previous.files], selection: previous.selection,
    });
    if (field.isConnected && field.value === previous.text) field.setSelectionRange(start, end, direction);
  }

  function selectItem(index: number) {
    const item = items[index];
    const field = textareaRef.current;
    // A slash menu can remain visible when the command is selected in the
    // native field. Editing that selection must never launch the command.
    if (!item || trigger === null || !field || field.value !== value ||
        field.selectionStart !== field.selectionEnd || (item.kind === 'session' && !validateSession(item.session))) return;
    if (item.kind === 'attachment') {
      mentionAttachment(item.choice, true);
      return;
    }
    if (item.kind === 'directory') {
      // The chat may already be nested. Anchor indexed paths at the workspace.
      const next = `/cd ${workspacePath.replace(/[\\/]$/, '')}/${item.path}`;
      pendingCaret.current = next.length;
      setDismissed(true);
      editPrompt(next, undefined, undefined, { before: value, files, inputType: 'choice' });
      return;
    }
    if (item.kind === 'command') {
      // App clears the slash text (or fills a template) and bumps focusSignal;
      // keep focus here too so the mouse path does not lose the caret.
      onCommand(item.command);
      // This action moves focus into the Inspector, even when its module
      // is still loading. Do not move it back to the composer afterward.
      if (item.command.builtin && item.command.name === 'todos') return;
      queueMicrotask(() => {
        const textarea = textareaRef.current;
        if (editablePrompt(textarea) && !textarea.closest('[inert]')) textarea.focus();
      });
      return;
    }
    // T65: an Agents row selects the chat's primary agent — it never inserts a
    // prompt token. Remove the typed `@query` so no stray text stays in the draft.
    if (item.kind === 'agent') {
      if (agentPickerDisabled || onAgent(item.agent.name) === false) return;
      const removed = removeMention(value, trigger);
      pendingCaret.current = removed.caret;
      setDismissed(true);
      setCaret(removed.caret);
      if (removed.value !== value) editPrompt(removed.value, undefined, removed.caret);
      queueMicrotask(() => {
        const textarea = textareaRef.current;
        if (!editablePrompt(textarea)) return;
        textarea.focus();
        const position = Math.min(removed.caret, textarea.value.length);
        textarea.setSelectionRange(position, position);
      });
      return;
    }
    // Skill rows insert the OpenCode-style `@<skill-id>` mention token; session
    // rows insert `@session:<uuid>` (T44, plain prompt text); file rows keep
    // inserting `@<path>` exactly as before.
    if (isCatalog(item)) {
      const row = popupRef.current?.querySelector('[data-choice-index="' + index + '"]');
      const text = row?.querySelector('[data-catalog-text]');
      if (!catalogOpen || !currentPrompt?.() || !windowVisible() || field !== document.activeElement ||
          document.querySelector('[aria-modal="true"], [role="menu"], dialog[open]') ||
          !optionInView(row) || text?.textContent !== item.text || text.scrollWidth > text.clientWidth + 1) return;
      if (item.kind === 'project') {
        if (!currentCatalogProject(item, projectMentions?.current())) return;
      } else if (hiddenModelIds.includes(item.id) || !currentCatalogModel(item, models)) return;
    }
    const token =
      isCatalog(item) ? item : item.kind === 'skill'
        ? item.skill.id
        : item.kind === 'session'
          ? (sessionMentionTarget(item.session.id) ?? item.session.id)
          : workspaceMentionLabel(item.path, item.path.includes('#') ? null : fileSearch.lines);
    // Use the same native replacement as Quick Open. Replacing a controlled
    // textarea value directly loses Undo and can duplicate text on Redo.
    const doc = field.ownerDocument;
    if (!editablePrompt(field) || !field.isConnected || field.dataset.composing ||
        field.closest('[inert], [hidden]') || doc.hidden || (ownsDictation && !ownsDictation()) ||
        (doc.activeElement === field ? field.selectionEnd !== trigger.end : doc.activeElement !== doc.body)) return;
    const inserted = applyMention(value, trigger, token);
    const replace = { start: trigger.start, end: trigger.end };
    const remote = item.kind === 'skill' && item.skill.scope === 'mcp' ? item.skill : null;
    const insert = () => applyMediaEdit(field, {
      replace, value: inserted.value, text: inserted.value.slice(trigger.start, inserted.caret),
      attachments: moveAttachmentMarks(attachments, value, inserted.value, replace),
      selection: { start: inserted.caret, end: inserted.caret },
    }, 'mention', !remote && !hasMarks);
    if (remote) {
      void mcpSkills.confirm(remote, insert, () => setPopupChoice({
        owner: pasteOwner, historySignal, value, item: null, kind: trigger.kind, ...replace,
      }));
    } else insert();
  }

  // --- "+" menu (T6.2 / T34): Commands / Context / Attach file / image -----
  function applyInsert(start: number, end: number, inserted: string, base: string = value) {
    if (!editablePrompt(textareaRef.current)) return;
    const next = base.slice(0, start) + inserted + base.slice(end);
    const caretPos = start + inserted.length;
    pendingCaret.current = caretPos;
    setDismissed(false);
    setCaret(caretPos);
    editPrompt(next, { start, end });
    queueMicrotask(() => {
      const textarea = textareaRef.current;
      if (!editablePrompt(textarea)) return;
      textarea.focus();
      const position = Math.min(caretPos, textarea.value.length);
      textarea.setSelectionRange(position, position);
    });
  }

  function caretSpan(): { start: number; end: number; base: string } {
    const el = textareaRef.current;
    const base = el?.value ?? value;
    return {
      start: el?.selectionStart ?? base.length,
      end: el?.selectionEnd ?? base.length,
      base,
    };
  }

  /** Prefix a space when the token would otherwise merge into the previous word. */
  function spaceBefore(base: string, start: number): string {
    return start > 0 && !/\s/.test(base[start - 1] ?? '') ? ' ' : '';
  }

  function selectPlusAction(action: PlusMenuAction) {
    setPlusOpen(false);
    if (action === 'dictate') {
      if (!reader.current) dictation.start();
      return;
    }
    if (action === 'commands') {
      const { start, end, base } = caretSpan();
      applyInsert(start, end, '/', base);
      return;
    }
    if (action === 'context') {
      const { start, end, base } = caretSpan();
      applyInsert(start, end, `${spaceBefore(base, start)}@`, base);
      return;
    }
    if (action === 'attach-reference') {
      openReference(plusRef.current);
      return;
    }
    if (action === 'attach-text' || action === 'attach-folder') {
      void pickContext(action === 'attach-folder');
      return;
    }
    if (action === 'attach-image') {
      void attachImage();
      return;
    }
    if (action === 'attach-recording') {
      void pickAttachments('recording');
      return;
    }
    if (action === 'attach-pdf') {
      void attachPdf();
      return;
    }
    void attachFile();
  }

  // Use the same insertion path from the plus menu, shortcut and palette.
  // A native file picker can return after the user switched chats or projects.
  const reader = useRef<AttachmentRead | null>(null);
  useLayoutEffect(() => {
    referenceFocus.current = null;
    setReference(null);
    setWorkspaceReview(null);
    setAttachmentBusy(null);
    setPlusBusy(null);
    setPreview(null);
    setAccessOpen(false);
    attachmentHistory.clear();
    return () => {
      reader.current?.release();
      reader.current = null;
    };
  }, [sessionId, workspacePath, editorKey, attachmentHistory]);

  function reviewWorkspaceFile() {
    const field = textareaRef.current;
    if (!reviewPath || !fileSearch.review || !trigger || !editablePrompt(field) || reader.current ||
        (document.activeElement !== field && document.activeElement !== reviewButton.current) ||
        document.querySelector('[aria-modal="true"], [role="menu"]')) return;
    const sameField = () => field === textareaRef.current && field.isConnected && !document.hidden &&
      editablePrompt(field) && !field.dataset.composing && !field.closest('[hidden]') &&
      field.value === value && attachmentsRef.current === attachments;
    const exact = () => sameField() && field.selectionStart === trigger.end && field.selectionEnd === trigger.end;
    if (!exact() || field.closest('[inert]') || !checkChoice()) return;
    const owner = onBeginWorkspaceContext?.();
    if (!owner) return;
    // A permission prompt temporarily inerts the frame. Keep the owner,
    // but never start a preview or apply an edit behind an overlay.
    const read = { ...owner, ready: () => owner.ready() && !field.closest('[inert]') };
    reader.current = read;
    const current = () => stillReading(read) && exact();
    setDismissed(true);
    setAttachmentBusy('context');
    setWorkspaceReview({
      target: { workspace: workspacePath, session_id: sessionId ?? null, path: reviewPath, lines: fileSearch.lines },
      read, current,
      finish(close, file, lines) {
        if (reader.current !== read) return;
        // Native dialog.close() can reset the returning textarea's caret to
        // zero. Verify selection before closing, then verify ownership again
        // before restoring that exact caret for the undoable editor change.
        const restore = current() && read.ready();
        close();
        if (restore && sameField() && read.ready()) {
          field.setSelectionRange(trigger.end, trigger.end);
          if (file) {
            const staged = stageLocalContext(attachments, file, false, nextAttachmentId);
            if (staged.errors.length) onAttachError(staged.errors[0]);
            else {
              const label = workspaceMentionLabel(reviewPath, lines ?? null);
              const edit = workspaceContextEdit(value, trigger, staged.attachments, label);
              if (edit) {
                field.focus({ preventScroll: true });
                if (document.activeElement === field && current() && read.ready()) {
                  commitCard(field, edit, 'review', { start: trigger.end, end: trigger.end });
                }
              } else onAttachError(CONTEXT_ERRORS.changed);
            }
          }
          referenceFocus.current = field;
        }
        setWorkspaceReview(null);
        finishRead(read);
      },
    });
  }

  function openReference(anchor: HTMLElement | null): boolean {
    if (permissionOpen || !contextEnabled || !isTauri() || dragActive || dictation.recording || preview) return false;
    const read = startRead(true);
    if (!read) return false;
    setReference({ read, anchor });
    setPlusBusy('attach-reference');
    setAttachmentBusy('context');
    return true;
  }

  // Capture both ends of the selection before a pointer press or menu
  // can move focus. Keep an internal path insertion on the same undo stack
  // as typed text, including the offsets of any existing attachment links.
  const mentionable = !locked && !composing && !editingComment && !local &&
    !preview && !plusOpen && !agentOpen && !accessOpen && !popupOpen && !searching && !attachmentBusy &&
    !plusBusy && !dragActive && !dictation.status && historyCursor === null;
  const voiceKey = useMemo(() => dictationShortcutAvailable(keymap) ? {
    isMac: keymap.isMac, label: formatChord(DICTATION_CHORD, keymap.isMac),
    aria: ariaKeyshortcutsForChord(DICTATION_CHORD, keymap.isMac) ?? undefined,
  } : undefined, [keymap]);
  const voiceReady = voiceKey && dictation.available && mentionable && !permissionOpen && !workspaceReview &&
    !sessionFindOpen && !referenceRead ? voiceKey : undefined;
  const queueReview = reviewFirstQueued && busy && !cancelling && mentionable && !sessionFindOpen &&
    !workspaceReview && !value && !quotes.length && !attachments.length && keymap.byChord.Enter === 'composerSend'
    ? reviewFirstQueued : undefined;
  const hold = busy && onHold && currentPrompt && mentionable && !workspaceReview && !sessionFindOpen;
  // Adding another quote or closing a comment editor can push Hold below
  // the compact tray. Reveal it once per change, leaving manual scroll alone.
  const heldTray = hold && hasQuotes ? [attachments[0]?.id, ...quotes.map(quote => quote.id)].join('/') : undefined;
  const revealedTray = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    if (editingComment) revealedTray.current = undefined;
    if (!heldTray || revealedTray.current === heldTray) return;
    revealedTray.current = heldTray;
    const button = wrapRef.current?.querySelector('.composer-hold button');
    const list = button?.closest<HTMLElement>('.composer-staged');
    if (!button || !list || list.contains(document.activeElement)) return;
    revealInComposer(button.closest('.composer-attachments'), button);
    revealInComposer(list, button);
  }, [heldTray, editingComment]);
  const attachmentCount = (
    <span className="composer-attachments-count" aria-hidden="true" data-testid="composer-attachments-count">
      {attachments.length}/{MAX_ATTACHMENT_COUNT}
    </span>
  );
  const quoteOnlyHold = !!hold && !attachments.length && quoteWaitingForPrompt;
  const busyHint = queueReview ? 'Enter reviews the first queued prompt' :
    quoteOnlyHold ? 'Add text or hold for review' :
    quotes.some(isHeldQuote) ? 'Send restored quotes when idle' :
    hold && attachments.length ? 'Send files when idle' : keys.busy;
  // Quick Open covers the editor. Only inspect the selection while it is
  // covered. The ordinary insertion target below still owns the edit.
  useImperativeHandle(quickMentionField, () => () => {
    const field = textareaRef.current;
    return mentionable && !reader.current && editablePrompt(field) && field.isConnected &&
      !field.dataset.composing && field.value === value ? field : null;
  });
  const mentionReady = localContextEnabled && mentionable;
  const mentionVersion = useRef(0);
  useLayoutEffect(() => () => { mentionVersion.current++; }, [mentionReady, workspacePath, sessionId, value, attachments]);
  useImperativeHandle(fileMentionRef, () => (path) => {
    const field = textareaRef.current;
    const card = field?.closest<HTMLElement>('.composer-card');
    if (!mentionReady || !editablePrompt(field) || !card || field.value !== value) return null;
    const { selectionStart, selectionEnd, selectionDirection } = field;
    const at = selectionDirection === 'backward' ? selectionStart : selectionEnd;
    const edit = fileMentionEdit(value, at, path, attachments);
    if (!edit) return null;
    const version = mentionVersion.current;
    const current = () => mentionVersion.current === version && !reader.current &&
      field === textareaRef.current && editablePrompt(field) && field.isConnected && !field.dataset.composing &&
      availableBehindDock(field) && field.value === value && field.selectionStart === selectionStart &&
      field.selectionEnd === selectionEnd && field.selectionDirection === selectionDirection;
    if (!current()) return null;
    return {
      card, current,
      insert() {
        if (!current() || field.closest('[inert]')) return;
        applyMediaEdit(field, edit, 'path');
      },
    };
  });

  useImperativeHandle(attachFileRef, () => attachFile);
  useImperativeHandle<ReferenceCommand, ReferenceCommand>(attachReferenceRef, () =>
    contextEnabled && !dragActive && !dictation.recording && !preview && !plusOpen && !agentOpen && !accessOpen
      ? openReference : null);
  useImperativeHandle(composeTarget, () => ({
    field: locked || attachmentBusy || plusBusy || dragActive ? null : textareaRef.current,
    addFiles: addPastedFiles,
  }));

  function startRead(context = false): AttachmentRead | null {
    if (reader.current) return null;
    reader.current = onBeginAttachmentRead ? onBeginAttachmentRead(context) : {
      current: () => true, release: () => {},
    };
    return reader.current;
  }

  function stillReading(read: AttachmentRead) {
    return reader.current === read && read.current();
  }

  function finishRead(read: AttachmentRead) {
    if (reader.current !== read) return;
    reader.current = null;
    read.release();
    setAttachmentBusy(null);
    setPlusBusy(null);
  }

  async function attachFile() {
    const field = textareaRef.current;
    if (reader.current || plusBusy || attachmentBusy || locked || composing || editingComment || local ||
        dragActive || preview || dictation.status || historyCursor !== null || isPrivateCommand(value) ||
        isPrivatePrefix(value) || !editablePrompt(field) || !field.isConnected || field.value !== value ||
        !availableBehindDock(field) || field.dataset.composing) return;
    setPlusOpen(false);
    const { selectionStart, selectionEnd, selectionDirection } = field;
    const at = selectionDirection === 'backward' ? selectionStart : selectionEnd;
    const origin = document.activeElement;
    const read: (AttachmentRead & { reveal?(): boolean }) | null = onBeginPathRead ? onBeginPathRead() : startRead();
    if (!read) return;
    reader.current = read;
    const current = () => {
      const active = document.activeElement;
      return stillReading(read) && textareaRef.current === field && editablePrompt(field) &&
        field.isConnected && availableBehindDock(field) && !field.dataset.composing && field.value === value &&
        field.selectionStart === selectionStart && field.selectionEnd === selectionEnd &&
        field.selectionDirection === selectionDirection && attachmentsRef.current === attachments &&
        (active === origin || active === field || active === document.body || active === document.documentElement);
    };
    const reveal = () => current() && (!read.reveal || read.reveal()) && current() && !field.closest('[inert]');
    try {
      if (!isTauri()) {
        // Plain browser preview opens the @ context menu instead.
        if (reveal()) applyInsert(at, at, `${spaceBefore(value, at)}@`);
        return;
      }
      setPlusBusy('attach');
      const picked = await pickWorkspaceFile();
      if (!picked?.trim() || !current()) return;
      const relative = await workspaceRelativePath(picked);
      if (!current()) return;
      const edit = fileMentionEdit(value, at, relative, attachments);
      if (!edit) {
        onAttachError('Could not insert this path at the cursor.');
        return;
      }
      if (!reveal()) return;
      // A palette search may own the document's native undo stack. Keep
      // this insertion and its original selection together in the editor.
      field.focus({ preventScroll: true });
      if (!current() || document.activeElement !== field || field.closest('[inert]')) return;
      if (mixedEditHistory(field)) {
        pathEnter.current = true;
        commitCard(field, edit, 'fallback', { start: selectionStart, end: selectionEnd });
      } else applyMediaEdit(field, edit, 'path');
    } catch {
      if (current()) onAttachError('Could not attach the file. Choose a file in this workspace.');
    } finally {
      finishRead(read);
    }
  }

  // --- T34/T115: attachment staging (picker / paste / drop) ----------------
  function nextAttachmentId(): string {
    attachmentIdRef.current += 1;
    return `att-${Date.now().toString(36)}-${attachmentIdRef.current}`;
  }

  function applyAttachmentResult(result: AttachmentStageResult): void {
    if (result.attachments.length !== attachmentsRef.current.length) onAttachmentsChange(result.attachments);
    for (const error of result.errors) {
      onAttachError(error);
    }
  }

  // Both native field paste and unclaimed transcript paste share this
  // guard. A permission or a local command can interrupt a slow file read
  // even when the prompt is back in the editor by the time it finishes.
  const pasteGeneration = useRef(0);
  useLayoutEffect(() => () => { pasteGeneration.current++; }, [pasteOwner, locked, permissionOpen, local, editingComment]);
  async function addPastedFiles(files: readonly File[], stillAllowed?: () => boolean) {
    const field = textareaRef.current;
    if (!files.some(canReadTextDrop)) return addAttachmentFiles(files, stillAllowed);
    if (!pasteReady(field) || permissionOpen || historyCursor !== null) return;
    const generation = pasteGeneration.current;
    return addAttachmentFiles(files, () => generation === pasteGeneration.current &&
      field === textareaRef.current && field.isConnected && !field.closest('[inert]') &&
      !isPrivatePrefix(field.value) && !isPrivateCommand(field.value) && (!stillAllowed || stillAllowed()), true);
  }

  /** Read browser `File`s (drop, paste, browser-preview picker) and stage them. */
  async function addAttachmentFiles(files: readonly File[], stillAllowed?: () => boolean, allowContext = false): Promise<void> {
    if (files.length === 0 || locked || attachmentBusy) return;
    const textContext = allowContext && files.some(canReadTextDrop);
    if (textContext && !contextEnabled) {
      if (attachments.length >= MAX_ATTACHMENT_COUNT) onAttachError(ATTACHMENT_ERRORS.tooMany);
      return;
    }
    const recordings = files.some(isRecordingFile);
    if (recordings && (local || editingComment || composing || dictation.recording)) return;
    const read = startRead(textContext || recordings);
    if (!read) return;
    setAttachmentBusy(recordings ? 'recording' : textContext ? 'context' : files.some(isPdfFile) ? 'document' : 'image');
    try {
      const result = await stageAttachmentFiles(
        attachmentsRef.current, files, nextAttachmentId, textContext,
        recordings && isTauri() ? inspectRecordingAttachment : undefined,
        () => stillReading(read) && (!stillAllowed || stillAllowed()),
      );
      if (stillReading(read) && (!stillAllowed || stillAllowed())) applyAttachmentResult(result);
    } catch (reason) {
      if (stillReading(read) && (!stillAllowed || stillAllowed())) {
        onAttachError(recordings ? recordingError(reason) :
          textContext ? contextPickError(reason) : `Could not attach the file: ${describeError(reason)}`);
      }
    } finally {
      finishRead(read);
    }
  }

  // The same attachment token covers the metadata list and the explicit
  // native choice. Retire both phases when an approval takes over, without
  // changing the text or attachments that were already in the draft.
  useLayoutEffect(() => {
    if (referenceRead) {
      if (permissionOpen || !stillReading(referenceRead) || locked || !isTauri()) {
        setReference(null);
        finishRead(referenceRead);
      }
      return;
    }
    const restore = referenceFocus.current;
    referenceFocus.current = null;
    if (!restore || permissionOpen || document.hidden || document.activeElement !== document.body ||
        document.querySelector('[aria-modal="true"], [data-question-dock]')) return;
    if (restore.isConnected && !restore.closest('[inert]')) restore.focus({ preventScroll: true });
  });

  function finishReference(read: AttachmentRead, file: ReadLocalContext | null, directory: boolean) {
    if (reader.current !== read) return;
    if (stillReading(read)) {
      if (file) applyAttachmentResult(stageLocalContext(attachmentsRef.current, file, directory, nextAttachmentId));
      referenceFocus.current = file ? textareaRef.current : reference?.anchor ?? textareaRef.current;
    }
    setReference(null);
    finishRead(read);
  }

  async function pickContext(directory: boolean) {
    if (!contextEnabled || !isTauri()) return;
    const read = startRead(true);
    if (!read) return;
    setPlusBusy(directory ? 'attach-folder' : 'attach-text');
    setAttachmentBusy('context');
    try {
      const file = await pickLocalContext(workspacePath, sessionId ?? null, directory);
      if (file !== null && stillReading(read)) {
        applyAttachmentResult(stageLocalContext(attachmentsRef.current, file, directory, nextAttachmentId));
      }
    } catch (reason) {
      if (stillReading(read)) onAttachError(contextPickError(reason));
    } finally {
      const owned = stillReading(read);
      finishRead(read);
      if (owned) {
        const field = textareaRef.current;
        if (field?.isConnected && document.activeElement === document.body && !field.closest('[inert]')) {
          field.focus({ preventScroll: true });
        }
      }
    }
  }

  async function attachImage() { await pickAttachments('image'); }
  async function attachPdf() { await pickAttachments('document'); }

  // Stage one file at a time to avoid buffering an entire multi-selection.
  async function pickAttachments(kind: 'image' | 'document' | 'recording') {
    if (plusBusy !== null || attachmentBusy || locked) return;
    setPlusOpen(false);
    const pdf = kind === 'document';
    const recording = kind === 'recording';
    if (recording && (local || editingComment || composing || dictation.recording)) return;
    if (!isTauri()) {
      if (recording) return onAttachError(RECORDING_ERRORS.native);
      (pdf ? pdfInputRef : fileInputRef).current?.click();
      return;
    }
    if (recording && attachmentsRef.current.filter(isPendingRecording).length >= MAX_RECORDINGS) {
      return onAttachError(RECORDING_ERRORS.tooMany);
    }
    if (recording && attachmentsRef.current.length >= MAX_ATTACHMENT_COUNT) return onAttachError(ATTACHMENT_ERRORS.tooMany);
    const read = startRead(recording);
    if (!read) return;
    setPlusBusy(recording ? 'attach-recording' : pdf ? 'attach-pdf' : 'attach-image');
    setAttachmentBusy(kind);
    try {
      const paths = await (recording ? pickRecordingFiles() : pdf ? pickPdfFiles() : pickImageFiles());
      if (!stillReading(read) || !paths.length) return;
      let staged = attachmentsRef.current.slice();
      const errors: string[] = [];
      for (const path of paths) {
        if (!stillReading(read)) return;
        if (staged.length >= MAX_ATTACHMENT_COUNT) {
          errors.push(ATTACHMENT_ERRORS.tooMany);
          break;
        }
        if (recording && staged.filter(isPendingRecording).length >= MAX_RECORDINGS) {
          errors.push(RECORDING_ERRORS.tooMany);
          break;
        }
        try {
          if (recording) {
            const file = await readRecordingAttachment(path);
            if (!stillReading(read)) return;
            if (!recordingMime(file?.media_type)) {
              errors.push(RECORDING_ERRORS.type);
              continue;
            }
            const result = stageAttachments(staged, [file], nextAttachmentId);
            staged = result.attachments;
            errors.push(...result.errors);
            continue;
          }
          const result = pdf
            ? stageReadDocuments(staged, [await readPdfAttachment(path)], nextAttachmentId)
            : await stageReadImageAttachments(staged, [await readImageAttachment(path)], nextAttachmentId);
          staged = result.attachments;
          errors.push(...result.errors);
        } catch (reason) {
          errors.push(recording ? recordingError(reason) : describeError(reason));
        }
      }
      if (stillReading(read)) applyAttachmentResult({ attachments: staged, errors: uniqueErrors(errors) });
    } catch (reason) {
      if (stillReading(read)) onAttachError(recording ? recordingError(reason) : describeError(reason));
    } finally {
      const restore = recording && stillReading(read);
      finishRead(read);
      if (restore) {
        const field = textareaRef.current;
        if (field?.isConnected && document.activeElement === document.body && !field.closest('[inert]') &&
            !document.querySelector('[aria-modal="true"], [data-question-dock]')) field.focus({ preventScroll: true });
      }
    }
  }

  function removeAttachment(id: string): void {
    const field = textareaRef.current;
    if (locked || composing || attachmentBusy || reader.current || !editablePrompt(field) || !field.isConnected ||
        field.closest('[inert]') || attachments !== attachmentsRef.current || field.value !== value) return;
    const operation = removeAttachmentMentions(value, attachments, id, {
      start: field.selectionStart, end: field.selectionEnd,
    });
    if (operation) {
      applyMediaEdit(field, operation);
      return;
    }
    const next = removePendingAttachment(attachments, id);
    if (next === attachments) return;
    // No linked text means no browser undo entry. Keep this one step
    // local to the field, without touching native text or recall history.
    if (historyCursor !== null || local || editingComment) {
      onAttachmentsChange(next);
      return;
    }
    const selection = { start: field.selectionStart, end: field.selectionEnd, direction: field.selectionDirection };
    attachmentHistory.record({ text: value, files: attachments, selection },
      { text: value, files: next, selection }, 'card');
    onChange(value, { draft: value, source: attachments, next });
    field.focus({ preventScroll: true });
  }

  function handleBrowserFilePick(event: ChangeEvent<HTMLInputElement>): void {
    const files = Array.from(event.currentTarget.files ?? []);
    event.currentTarget.value = '';
    void addAttachmentFiles(files);
  }

  // A copy is valid only in the same live tray. It holds UTF-16 offsets
  // and an opaque clipboard token, never an attachment body or a path.
  const copied = useRef<LocalCopy | null>(null);
  useLayoutEffect(() => () => { copied.current = null; }, [pasteOwner]);
  useLayoutEffect(() => {
    const copy = copied.current;
    if (copy && [...copy.marks.keys()].some((id) => !attachments.some((file) => file.id === id))) {
      copied.current = null;
    }
  }, [attachments]);

  function copyMentions(event: ReactClipboardEvent<HTMLTextAreaElement>) {
    copied.current = null;
    const field = event.currentTarget;
    if (!event.cancelable || event.defaultPrevented || !hasMarks || local || composing || locked ||
        field.value !== value) return;
    const range = { start: field.selectionStart, end: field.selectionEnd };
    copied.current = copyLinkedText(value, range, attachments, event.clipboardData);
    if (!copied.current) return;
    event.preventDefault();
    if (event.type === 'cut') {
      const next = value.slice(0, range.start) + value.slice(range.end);
      applyMediaEdit(field, { replace: range, text: '', value: next,
        attachments: moveAttachmentMarks(attachments, value, next, range),
        selection: { start: range.start, end: range.start } });
    }
  }

  function pasteReady(field: HTMLTextAreaElement | null): field is HTMLTextAreaElement {
    return editablePrompt(field) && field.isConnected && !locked && !composing && !local &&
      !editingComment && !attachmentBusy && !plusBusy && !dictation.recording && !reader.current &&
      !field.closest('[inert]') && !field.dataset.composing && field.value === value &&
      attachmentsRef.current === attachments && !isPrivatePrefix(value);
  }

  // Inserting thousands of lines through execCommand can block the renderer
  // for seconds. Keep the controlled draft, tray and selection as one undo
  // unit, without inserting labels or hidden delimiters into the prompt.
  function commitPaste(field: HTMLTextAreaElement, edit: MediaEdit) {
    field.focus({ preventScroll: true });
    if (!pasteReady(field) || document.activeElement !== field || document.querySelector('[aria-modal="true"]')) return;
    commitCard(field, edit, 'paste', edit.replace);
  }

  // Keep a reviewed mention and its new card together. WebKit can group
  // a native insertion with the keystrokes that preceded the review.
  function commitCard(field: HTMLTextAreaElement, edit: MediaEdit, kind: 'paste' | 'review' | 'fallback',
    range: MediaEdit['replace']) {
    const before = { ...range, direction: field.selectionDirection };
    const selection = { ...edit.selection, direction: field.selectionDirection };
    if (historyCursor === null) {
      attachmentHistory.record({ text: value, files: attachments, selection: before },
        { text: edit.value, files: edit.attachments, selection }, kind);
    }
    setDismissed(true);
    beforeInput.current = null;
    restoreSelection.current = { text: edit.value, files: edit.attachments, selection };
    onChange(edit.value, { draft: value, source: attachments, next: edit.attachments });
  }

  function insertPaste(field: HTMLTextAreaElement, text: string, range: { start: number; end: number },
    source?: PendingAttachment) {
    const normalized = inlineText(text);
    const next = value.slice(0, range.start) + normalized + value.slice(range.end);
    if (isPrivateCommand(next) || isPrivatePrefix(next)) {
      onAttachError('A large paste can’t replace a local command.');
      return;
    }
    const files = source ? attachments.filter((file) => file !== source) : attachments;
    const end = range.start + normalized.length;
    commitPaste(field, {
      text: normalized, replace: range, value: next, selection: { start: end, end },
      attachments: moveAttachmentMarks(files, value, next, range),
    });
    setPreview(null);
  }

  function pasteText(text: string, range: { start: number; end: number }, transfer: DataTransfer | null,
    native = false) {
    const field = textareaRef.current;
    if (!text) return false;
    if (text.length > MAX_CONTEXT_BYTES) {
      onAttachError(CONTEXT_ERRORS.size);
      return true;
    }
    const stage = pasteAsContext(value, range, text);
    if (!pasteReady(field)) {
      if (!stage && (native || !longDraft(text))) return false;
      onAttachError('Finish the current action before pasting a large block of text.');
      return true;
    }
    const linked = pasteLinkedText(copied.current, transfer, text, value, range, attachments);
    if (linked) {
      if (linked.value === value || longDraft(linked.text)) commitPaste(field, linked);
      else applyMediaEdit(field, linked);
      return true;
    }
    if (stage) {
      if (isPrivateCommand(text) || isPrivatePrefix(text)) {
        onAttachError('A local command can’t be attached as pasted text.');
        return true;
      }
      if (!contextEnabled || historyCursor !== null) {
        onAttachError(attachments.length >= MAX_ATTACHMENT_COUNT ? ATTACHMENT_ERRORS.tooMany :
          'Large text can’t be attached here. Return to an editable draft and paste again.');
        return true;
      }
      const result = pastedContext(attachments, text, nextAttachmentId);
      if (result.errors.length) {
        onAttachError(result.errors[0]);
        return true;
      }
      commitPaste(field, {
        value, replace: range, text: '', selection: range, attachments: result.attachments,
      });
      return true;
    }
    // Keep native clipboard events native. A menu insertion via insertText
    // can be coalesced with earlier typing by WebKit, so give ordinary
    // reviewed draft replacements their own reversible step.
    if (native) return false;
    if (!longDraft(text)) {
      if (historyCursor !== null || !currentPrompt?.() || transfer ||
          !plainDraftPosition({ text: value, ...range, direction: field.selectionDirection })) return false;
      const inserted = inlineText(text);
      const next = value.slice(0, range.start) + inserted + value.slice(range.end);
      const end = range.start + inserted.length;
      if (next === value || !plainDraftPosition({ text: next, start: end, end, direction: 'none' })) return false;
      directoryBefore.current = null;
      fileSearch.clear();
    }
    insertPaste(field, text, range);
    return true;
  }

  useLayoutEffect(() => {
    const field = textareaRef.current;
    if (field) return trackNativeEdits(field);
  }, [editorKey, historySignal]);

  function historyAvailable(field: HTMLTextAreaElement, redo: boolean) {
    return pasteReady(field) && historyCursor === null && !!currentPrompt?.() &&
      !document.hidden && !document.querySelector('[aria-modal="true"]') &&
      !field.closest('[hidden],[aria-hidden="true"]') &&
      (attachmentHistory.available(value, attachments, redo) ||
        (!attachments.length && !!draftEditing?.available(redo)) || nativeEditAvailable(field, redo));
  }

  function replayDraftEdit(field: HTMLTextAreaElement, redo: boolean, menu: boolean): boolean {
    // A native undo may fall back to a plain input event in a WebView.
    directoryBefore.current = { before: value, inputType: redo ? 'historyRedo' : 'historyUndo' };
    if ((attachmentHistory.hasCard(redo) || attachmentHistory.hasSplit(redo)) && replayMedia(redo)) {
      directoryBefore.current = null;
      return true;
    }
    const ready = !reader.current && editablePrompt(field) &&
      !field.closest('[hidden],[aria-hidden="true"]') && document.hasFocus();
    if (ready && draftEditing && !attachments.length && currentPrompt?.() && draftEditing.available(redo)) {
      const position = draftEditing.restore(redo);
      if (!position) return false;
      beforeInput.current = directoryBefore.current = null;
      fileSearch.clear();
      mcpSkills.clear();
      attachmentHistory.clear();
      setDismissed(true);
      restoreSelection.current = { text: position.text, files: attachments, selection: position };
      onChange(position.text);
      return true;
    }
    // A document command here could also rewind an unrelated editor.
    if (mixedEditHistory(field)) {
      directoryBefore.current = null;
      return true;
    }
    // Group WebKit's path events so the observer sees the path boundary.
    // Leave ordinary keyboard edits to the focused WebView.
    if (ready && (menu || attachmentHistory.nativePath(value, attachments, redo)) &&
        (!menu || nativeEditAvailable(field, redo)) && typeof document.execCommand === 'function') {
      try {
        return document.execCommand(redo ? 'redo' : 'undo') || field.value !== value || document.activeElement !== field;
      } catch { /* Leave unsupported commands to the WebView. */ }
    }
    return false;
  }

  useLayoutEffect(() => {
    const field = textareaRef.current;
    if (field) return bindFieldPaste(field, {
      owner: pasteReceipt,
      history: {
        ...historyKeys,
        available: redo => historyAvailable(field, redo),
        apply: redo => {
          if (!replayDraftEdit(field, redo, true)) directoryBefore.current = null;
        },
      },
      plain: {
        shortcut: pasteShortcut,
        current: () => pasteReady(field) && historyCursor === null && !document.hidden &&
          !document.querySelector('[aria-modal="true"]') && !!currentPrompt?.(),
        insert: (text, range) => {
          const error = plainPasteError(value, range, text);
          if (error) return onAttachError(error);
          // Bypass transfer decoding, attachment restoration and directory completion.
          directoryBefore.current = null;
          fileSearch.clear();
          insertPaste(field, text, range);
        },
      },
      handle: (text, range, transfer) => {
        if (pasteText(text, range, transfer)) return true;
        directoryBefore.current = { before: field.value, inputType: 'insertFromPaste', selection: range };
        return false;
      },
    });
  });

  function handleComposerPaste(event: ReactClipboardEvent<HTMLFormElement>): void {
    if (event.defaultPrevented || !event.cancelable) return;
    if (locked) {
      if (keepFocusWhileLocked) event.preventDefault();
      return;
    }
    const field = textareaRef.current;
    const inEditor = field && event.target === field;
    const { files, text } = inEditor ? composerClipboard(event.clipboardData, true)
      : { files: clipboardAttachmentFiles(event.clipboardData), text: '' };
    if (files.length) {
      event.preventDefault();
      void addPastedFiles(files);
      return;
    }
    if (!inEditor || !text) return;
    if (pasteText(text, { start: field.selectionStart, end: field.selectionEnd }, event.clipboardData, true)) {
      event.preventDefault();
    }
  }

  // Drag/drop: only file drags are intercepted; text/URL drags keep native
  // behavior. A depth counter keeps the drop highlight stable while the
  // pointer crosses child elements.
  function handleDragEnter(event: ReactDragEvent<HTMLFormElement>): void {
    if (locked || !transferHasFiles(event.dataTransfer)) return;
    event.preventDefault();
    dragDepthRef.current += 1;
    setDragActive(true);
  }

  function handleDragOver(event: ReactDragEvent<HTMLFormElement>): void {
    if (locked || !transferHasFiles(event.dataTransfer)) return;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
  }

  function handleDragLeave(event: ReactDragEvent<HTMLFormElement>): void {
    if (!transferHasFiles(event.dataTransfer)) return;
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) setDragActive(false);
  }

  function handleDrop(event: ReactDragEvent<HTMLFormElement>): void {
    if (locked && keepFocusWhileLocked) event.preventDefault();
    if (locked || !transferHasFiles(event.dataTransfer)) return;
    event.preventDefault();
    dragDepthRef.current = 0;
    setDragActive(false);
    if (event.target instanceof Element && event.target.closest('.quote-comment-editor')) return;
    void addAttachmentFiles(droppedFiles(event.dataTransfer), undefined, true);
  }

  // A drop outside the composer must never leave the highlight stuck on.
  useEffect(() => {
    if (!dragActive) return;
    const reset = () => {
      dragDepthRef.current = 0;
      setDragActive(false);
    };
    window.addEventListener('drop', reset);
    window.addEventListener('dragend', reset);
    return () => {
      window.removeEventListener('drop', reset);
      window.removeEventListener('dragend', reset);
    };
  }, [dragActive]);

  function closePlus(restoreFocus = true) {
    setPlusOpen(false);
    // Restore before returning from Escape. A later frame would steal
    // focus from a preview, the editor or the next control the user chose.
    if (restoreFocus) plusRef.current?.focus({ preventScroll: true });
  }

  function accessControlDisabled(): boolean {
    return locked || mode === 'explore';
  }

  function closeAccess(restoreFocus = true) {
    setAccessOpen(false);
    if (restoreFocus) requestAnimationFrame(() => accessTriggerRef.current?.focus());
  }

  function focusAccessOption(delta: number) {
    const options = Array.from(
      accessRef.current?.querySelectorAll<HTMLButtonElement>(
        '[role="menuitemradio"], [role="menuitem"]:enabled',
      ) ?? [],
    );
    if (options.length === 0) return;
    const current = options.indexOf(document.activeElement as HTMLButtonElement);
    const next =
      current < 0
        ? delta > 0
          ? 0
          : options.length - 1
        : (current + delta + options.length) % options.length;
    options[next]?.focus();
  }

  function openAccessMenu(focus: 'first' | 'last' = 'first') {
    if (accessControlDisabled()) return;
    setDismissed(true);
    setPlusOpen(false);
    setAgentOpen(false);
    setAccessOpen(true);
    requestAnimationFrame(() => focusAccessOption(focus === 'first' ? 1 : -1));
  }

  function chooseAccess(next: AccessMode) {
    setAccessOpen(false);
    if (next !== accessMode) onAccessMode(next);
    requestAnimationFrame(() => accessTriggerRef.current?.focus());
  }

  function handleAccessTriggerKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      openAccessMenu(event.key === 'ArrowDown' ? 'first' : 'last');
    } else if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeAccess(true);
    }
  }

  function handleAccessMenuKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeAccess(true);
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      focusAccessOption(1);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      focusAccessOption(-1);
    } else if (event.key === 'Tab') {
      setAccessOpen(false);
    }
  }

  // --- T65: custom primary agent picker (role=menu / menuitemradio) --------
  function closeAgent(restoreFocus = true) {
    setAgentOpen(false);
    if (restoreFocus) requestAnimationFrame(() => agentTriggerRef.current?.focus());
  }

  function focusAgentOption(delta: number) {
    const options = Array.from(
      agentRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]') ?? [],
    );
    if (options.length === 0) return;
    const current = options.indexOf(document.activeElement as HTMLButtonElement);
    let next: number;
    if (Math.abs(delta) >= 999) {
      // Home (negative) / End (positive) jump to the edges without wrapping.
      next = delta > 0 ? options.length - 1 : 0;
    } else if (current < 0) {
      next = delta > 0 ? 0 : options.length - 1;
    } else {
      next = (current + delta + options.length) % options.length;
    }
    options[next]?.focus();
  }

  function openAgentMenu(focus: 'first' | 'last' = 'first') {
    if (agentPickerDisabled) return;
    setDismissed(true);
    setPlusOpen(false);
    setAccessOpen(false);
    setAgentOpen(true);
    requestAnimationFrame(() => {
      // Open with focus on the currently selected option, not always the first.
      const options = Array.from(
        agentRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]') ?? [],
      );
      const selected = options.find((option) => option.getAttribute('aria-checked') === 'true');
      if (selected) selected.focus();
      else focusAgentOption(focus === 'first' ? 1 : -1);
    });
  }

  function chooseAgent(next: string) {
    setAgentOpen(false);
    if (next !== agent) onAgent(next);
    requestAnimationFrame(() => {
      const trigger = agentTriggerRef.current;
      if (trigger) trigger.focus();
      // Choosing Build can remove the only remaining agent control.
      else if (agentMissing && document.activeElement === document.body &&
          !document.querySelector('[aria-modal="true"], [role="menu"], [data-question-dock]')) {
        textareaRef.current?.focus({ preventScroll: true });
      }
    });
  }

  function handleAgentTriggerKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    guardStopKey(event);
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      openAgentMenu(event.key === 'ArrowDown' ? 'first' : 'last');
    } else if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeAgent(true);
    }
  }

  function handleAgentMenuKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    guardStopKey(event);
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeAgent(true);
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      focusAgentOption(1);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      focusAgentOption(-1);
    } else if (event.key === 'Home') {
      event.preventDefault();
      focusAgentOption(-999);
    } else if (event.key === 'End') {
      event.preventDefault();
      focusAgentOption(999);
    } else if (event.key === 'Enter' || event.key === ' ') {
      // Explicit activation mirrors native buttons and works with any
      // assistive tech; the focused menuitemradio is chosen.
      const active = document.activeElement;
      if (active instanceof HTMLButtonElement && event.currentTarget.contains(active) &&
          active.getAttribute('role') === 'menuitemradio') {
        event.preventDefault();
        active.click();
      }
    } else if (event.key === 'Tab') {
      setAgentOpen(false);
    }
  }

  function handleKeydown(event: KeyboardEvent<HTMLTextAreaElement>) {
    directoryBefore.current = null;
    if (event.defaultPrevented) return;
    if (!locked && pasteShortcut && event.shiftKey && !event.altKey && !event.getModifierState('AltGraph') &&
        (keymap.isMac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey) &&
        (event.code === 'KeyV' || event.key.toLowerCase() === 'v')) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat && !composing && !event.nativeEvent.isComposing && event.keyCode !== 229) {
        void pastePlainShortcut(event.currentTarget).then(outcome => {
          if (outcome === 'failed') onAttachError('Could not paste from the clipboard.');
          else if (outcome === 'empty') onAttachError('Clipboard contains no plain text.');
        });
      }
      return;
    }
    if (composing || event.nativeEvent.isComposing || event.keyCode === 229) {
      // A WebView may omit isComposing on the key that cancels composition.
      event.stopPropagation();
      return;
    }
    // Shift+Enter can move focus here before the key comes up. Repeats
    // from that same press must not add newlines or submit the draft.
    if (event.key === 'Enter' && pathEnter.current) {
      if (event.repeat) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      pathEnter.current = false;
    }
    if (locked) {
      if (keepFocusWhileLocked) {
        event.stopPropagation();
        if (typingOnly && !event.metaKey && (!event.ctrlKey || event.getModifierState('AltGraph') ||
            (event.altKey && event.key.length === 1)) &&
            (event.key.length === 1 || ['Dead', 'Backspace', 'Delete', 'ArrowLeft', 'ArrowRight',
              'ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key))) return;
        if (event.key !== 'Tab' && !((event.metaKey || event.ctrlKey) && !event.altKey &&
            ['a', 'c'].includes(event.key.toLowerCase()))) event.preventDefault();
      }
      return;
    }
    // A shortcut only records from the live editor itself. Browser viewport
    // toggles use the same keys in the browser pane.
    if ((voiceReady || (dictation.recording && voiceKey)) && event.currentTarget === document.activeElement &&
        matchesDictationShortcut(event.nativeEvent, keymap.isMac)) {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (dictation.recording) dictation.finish();
      else if (!reader.current) dictation.start(event.nativeEvent);
      return;
    }
    const binding = composerKey(event.nativeEvent, keymap);
    if (workspaceReview && !permissionOpen && event.key === 'Escape' &&
        !document.querySelector('[aria-modal="true"]')) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) workspaceReview.finish(() => {});
      return;
    }
    if (reviewPath && !binding && !event.ctrlKey && !event.metaKey && !event.altKey &&
        !event.getModifierState('AltGraph') && event.currentTarget.selectionStart === event.currentTarget.selectionEnd) {
      if (reviewShortcut && event.key === 'F4' && !event.shiftKey) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) reviewWorkspaceFile();
        return;
      }
      if (event.key === 'Tab' && event.shiftKey) {
        event.preventDefault();
        reviewButton.current?.focus();
        return;
      }
    }
    if (dictation.recording && (binding || event.key === 'Enter')) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) dictation.finish();
      return;
    }
    // Leave ordinary typing to native history. A card-only edit and the
    // remaining parts of a coalesced path insertion have no native step.
    const key = event.key.toLowerCase();
    const undoKey = key === 'z' || (!keymap.isMac && key === 'y' && !event.shiftKey);
    const platform = keymap.isMac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
    if (!binding && undoKey && platform && !event.altKey && event.repeat && mixedEditHistory(event.currentTarget)) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (!binding && undoKey && platform && !event.altKey && !event.repeat &&
        document.activeElement === event.currentTarget && event.currentTarget.value === value &&
        !event.currentTarget.closest('[inert]') && !document.querySelector('[aria-modal="true"], [role="menu"]') &&
        !resolveKeymapAction(event.nativeEvent, keymap, keymap.isMac)) {
      const redo = key === 'y' || event.shiftKey;
      if (replayDraftEdit(event.currentTarget, redo, false)) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
    }
    if (binding && (agentOpen || accessOpen || plusOpen || modelPickerOpen || projectMenuOpen ||
        worktreeMenuOpen || event.currentTarget.closest('[inert]') ||
        event.currentTarget.ownerDocument.querySelector('[aria-modal="true"]'))) {
      event.preventDefault();
      return;
    }
    // Only a typed ! in an empty prompt is a shortcut. Pasted text, drafts,
    // recalled prompts, attachments and quotes always stay in chat mode.
    if (event.key === '!' && !event.repeat && !event.nativeEvent.isComposing && event.keyCode !== 229 &&
        !event.ctrlKey && !event.metaKey && !event.altKey && !value && !quotes.length &&
        !attachments.length && !attachmentBusy && !plusBusy && onShell?.()) {
      event.preventDefault();
      return;
    }
    const step = popupOpen && !binding ? pickerFieldStep(event.nativeEvent, keymap, textareaRef.current) : null;
    const hasSelection = event.currentTarget.selectionStart !== event.currentTarget.selectionEnd;
    const editingSelection = popupOpen && (hasSelection || event.currentTarget.value !== value);
    if (editingSelection && step) return;
    const submitting = (event.key === 'Enter' && !event.shiftKey) || (!!binding && binding !== 'composerNewline');
    const selectedDirectory = hasSelection && submitting && directoryArgument(value) !== undefined;
    // A vanished row must not turn the same keystroke into a send, queue,
    // steer or history recall. Require a new choice, an edit or Escape.
    const guarded = changedChoice || unresolvedMention || editingSelection;
    const accepts = submitting || (event.key === 'Tab' && !event.shiftKey);
    // Enter and Tab can accept a row even when composerKey ignores AltGraph.
    if (accepts && ((popupOpen && event.getModifierState('AltGraph')) ||
        (isCatalog(choice) && (event.altKey || event.metaKey || event.ctrlKey)))) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (selectedDirectory || (guarded && (accepts || (step && (!items.length || event.repeat))))) {
      event.preventDefault();
      event.stopPropagation();
      if (selectedDirectory && !event.repeat) onSelectedDirectory?.(event.currentTarget);
      return;
    }
    // Find takes priority over the fixed Ctrl+G stop gesture. Otherwise
    // cancel only the visible list, including empty or stale results.
    if (popupOpen && (event.key === 'Escape' || (!sessionFindOpen && !event.getModifierState('AltGraph') &&
        matchesFixedStopTurn(event.nativeEvent, keymap.isMac)))) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) setDismissed(true);
      return;
    }
    if (popupOpen && items.length > 0) {
      if (step) {
        event.preventDefault();
        const down = step === 'next';
        const direction = down ? 1 : -1;
        const edge = scrolled || (!changedChoice && !visibleChoice())
          ? visibleOptionAtEdge(popupRef.current, direction) : -1;
        if (edge >= 0) highlight(edge);
        else if (!scrolled) highlight(changedChoice ? down ? 0 : items.length - 1
          : stepMentionIndex(active, direction, items.length));
        return;
      }
      if (event.key === 'Tab' && !event.shiftKey) {
        event.preventDefault();
        if (!event.repeat && checkChoice()) selectItem(active);
        return;
      }
      // Directory suggestions complete on Tab or click. Enter always uses
      // the exact typed path, including folders missing from the index.
      if (event.key === 'Enter' && !completingDirectory && !event.shiftKey) {
        // Menu navigation owns Enter even after the submit key changes.
        event.preventDefault();
        if (!event.repeat && checkChoice()) selectItem(active);
        return;
      }
      if (!completingDirectory && binding && binding !== 'composerNewline') {
        // A remapped send key must not send the partially typed menu query.
        event.preventDefault();
        return;
      }
    }

    if (event.key === 'ArrowUp' && platform && !event.shiftKey && !event.altKey &&
        !event.getModifierState('AltGraph') && !event.repeat && !binding && queueEdit &&
        !reader.current && !mediaEdit.current && event.currentTarget === document.activeElement &&
        !event.currentTarget.value && !event.currentTarget.dataset.composing && editablePrompt(event.currentTarget) &&
        !document.querySelector('[aria-modal="true"], [role="menu"], dialog[open], .prompt-history') &&
        !resolveKeymapAction(event.nativeEvent, keymap, keymap.isMac) &&
        firstEditVisible(queueEdit) && queueEdit.start(event.currentTarget)) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }

    if (event.key === 'ArrowUp' && event.shiftKey && !event.ctrlKey && !event.metaKey &&
        !event.altKey && !event.repeat && !binding && canSearch && !historySearch && !reader.current &&
        !mediaEdit.current && event.currentTarget === document.activeElement && !event.currentTarget.value &&
        event.currentTarget.selectionStart === event.currentTarget.selectionEnd && editablePrompt(event.currentTarget) &&
        !event.currentTarget.closest('[inert]') && !document.querySelector('[aria-modal="true"],[role="menu"]') &&
        !resolveKeymapAction(event.nativeEvent, keymap, keymap.isMac) && promptHistory.current()) {
      const entries = searchablePrompts(promptHistory.entries);
      if (entries.length) {
        event.preventDefault();
        event.stopPropagation();
        setHistorySearch({ source: promptHistory, entries, signal: focusSignal });
        return;
      }
    }

    // A logical line can span many visual rows. Only a fresh Up at the
    // beginning enters recall. Holding Up from further down must stop at
    // the beginning instead of replacing the draft on a repeated key.
    const browsing = historyCursor !== null;
    const field = event.currentTarget;
    if ((event.key === 'ArrowUp' || (browsing && event.key === 'ArrowDown')) &&
        historyCount > 0 && (browsing || !event.repeat) && !hasSelection &&
        (field.selectionStart === 0 || (browsing && field.selectionStart === field.value.length)) &&
        !binding && !event.shiftKey && !event.altKey && !event.metaKey && !event.ctrlKey &&
        !event.getModifierState('AltGraph') && field === document.activeElement &&
        editablePrompt(field) && !field.closest('[inert]') && !field.dataset.composing &&
        !document.querySelector('[aria-modal="true"], [role="menu"]') &&
        (field.value === value || field.value === value.replace(/\r\n?/g, '\n'))) {
      event.preventDefault();
      if (!browsing) {
        unsavedPosition.current = viewport?.remember(field) ? null : {
          owner: pasteOwner, length: field.value.length, top: field.scrollTop,
        };
      }
      onHistoryNavigate(event.key === 'ArrowUp' ? 'older' : 'newer');
      return;
    }
    if (!binding) return;
    if (binding === 'composerNewline') {
      // Keep native textarea editing and undo for plain / Shift+Enter.
      if (event.key === 'Enter' && !event.ctrlKey && !event.metaKey && !event.altKey) return;
      event.preventDefault();
      const { start, end, base } = caretSpan();
      applyInsert(start, end, '\n', base);
      return;
    }
    event.preventDefault();
    if (binding === 'unboundEnter' || event.repeat) return;
    if (!hasText) {
      const field = event.currentTarget;
      if (queueReview?.current && binding === 'composerSend' && queueEnterKey(event.nativeEvent) &&
          !reader.current && field === textareaRef.current &&
          field === document.activeElement && currentPrompt?.() && canReviewFromField(field)) {
        event.stopPropagation();
        queueReview.current(field);
      }
      return;
    }
    // A recovered quote requires an explicit Send. Route queue keys to
    // the app's guard before any idle attachment fallback can send instead.
    if ((binding === 'composerQueue' || binding === 'composerQueueFirst') && quotes.some(isHeldQuote)) {
      if (!locked && !cancelling && !attachmentBusy && !reader.current) onQueue();
      return;
    }
    if (review) {
      if ((goal || turn) && (binding === 'composerQueue' || binding === 'composerQueueFirst')) return;
      if (turn && (busy || !canSend || binding === 'composerInPlace')) return;
      if (!locked && !cancelling && !attachmentBusy && !reader.current) onSend();
      return;
    }
    const queueFirst = binding === 'composerQueueFirst';
    const inPlace = binding === 'composerInPlace';
    if ((queueFirst || inPlace) && cancelling) return;
    // Follow-up preference, queue fallback and Fast confirmation depend on
    // the chosen action. Physical modifiers no longer decide how to send.
    const action = queueFirst && busy ? 'queue' : resolveComposerSubmitAction({
      key: 'Enter',
      shiftKey: false,
      altKey: binding === 'composerQueue',
      metaOrCtrl: binding === 'composerSendMod',
      busy,
      locked,
      hasText,
      followUpBehavior,
    });
    if (action === 'newline' || action === 'ignore') return;
    if (attachmentBusy || reader.current || media?.blocked) return;
    if (action === 'steer') {
      // T55: steering is text-only in v1. Staged attachments are never silently
      // dropped: block the steer with a short toast; the attachments and the
      // draft stay in the composer until the turn finishes (Enter then sends
      // them).
      if (attachments.length > 0) {
        onAttachError(queueErrors.steer);
        return;
      }
      if (inPlace) onSteer('in-place');
      else onSteer();
      return;
    }
    if (action === 'queue') {
      // T23's queue is text-only. With attachments staged we never silently drop
      // them into a text queue: while a turn is running, Enter/Alt+Enter/Queue
      // are blocked with a short toast; Alt+Enter while idle sends directly
      // (the queue drains immediately anyway, so this is the same outcome
      // without losing the attachments).
      if (attachments.length > 0) {
        const mode = resolveImageQueueAction({ busy, locked, canSend });
        if (mode === 'block') {
          onAttachError(queueErrors.busy);
        } else if (mode === 'send') {
          // Alt+Enter requests a queue. Attachments must go directly, but
          // this fallback must not opt the user into paid priority processing.
          if (fastArmed) onSend('queue-fallback');
          else onSend();
        }
        return;
      }
      if (queueFirst) onQueue('first');
      else if (inPlace) onQueue('in-place');
      else onQueue();
      return;
    }
    // Direct send while idle stays guarded by the existing canSend checks
    // (syncing, pending permission, empty draft).
    if (busy || locked || !canSend) return;
    // Queue First when idle is an ordinary, standard-speed direct send.
    if (queueFirst) onSend('queue-fallback');
    else if (inPlace) onSend('in-place');
    else onSend();
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!busy && !locked && canSend && !attachmentBusy && !reader.current && !media?.blocked) {
      onSend();
    }
  }

  function attachmentButton(choice: AttachmentChoice) {
    const { attachment, label } = choice;
    return (
      <button
        type="button"
        className="composer-attachment-name"
        title={`${attachment.name} · Insert @${label}`}
        aria-label={`Mention @${label}`}
        disabled={locked || composing || !!local || editingComment}
        onMouseDown={(event) => event.preventDefault()}
        onClick={() => mentionAttachment(choice)}
      >
        <AtSign aria-hidden="true" size={11} />{label}
      </button>
    );
  }

  function renderRow(item: PopupItem, index: number, position = index + 1, size = items.length) {
    const selected = index === active;
    const option = {
      id: `${listId}-option-${index}`, role: 'option', 'aria-selected': selected,
      'data-choice-index': index,
      'aria-posinset': position, 'aria-setsize': size,
      // Layout changes under a stationary pointer do not count as a new
      // choice. Revalidate a press that spans a refresh before clicking.
      onMouseMove: (event: MouseEvent) => {
        // The first actual move inside a WebView can have zero movementX/Y.
        const last = popupPointer.current;
        popupPointer.current = { x: event.clientX, y: event.clientY };
        if (!event.buttons && (last?.x !== event.clientX || last.y !== event.clientY)) highlight(index);
      },
      onPointerDown: (event: PointerEvent) => {
        if (event.button !== 0) return;
        filePress.current = item.kind === 'file' ? fileSearch.action : null;
        popupPointer.current = { x: event.clientX, y: event.clientY };
        highlight(index);
      },
      onPointerCancel: () => { filePress.current = null; },
      onClick: (event: MouseEvent) => {
        const pressed = filePress.current;
        filePress.current = null;
        if (event.detail && item.kind === 'file' && pressed !== fileSearch.action) return;
        if (event.detail === 0 || (popupChoice && selected)) selectItem(index);
      },
    } as const;
    if (item.kind === 'command') {
      return (
        <div
          key={`command:${item.command.name}:${index}`}
          {...option}
          aria-label={'/' + item.command.name}
          aria-description={[item.command.description, item.command.mcp && 'MCP', item.command.hint]
            .filter(Boolean).join(' · ') || undefined}
          className={`composer-popup-row${selected ? ' is-active' : ''}`}
        >
          <Terminal size={13} className="composer-popup-icon" aria-hidden="true" />
          <span className="composer-popup-name mono">/{item.command.name}</span>
          {item.command.mcp && <span className="composer-popup-badge">MCP</span>}
          <span className="composer-popup-description">{item.command.description}</span>
          {item.command.hint && (
            <span className="composer-popup-hint mono">{item.command.hint}</span>
          )}
        </div>
      );
    }
    if (item.kind === 'attachment') {
      const { attachment, label, position } = item.choice;
      const image = isPendingImage(attachment);
      return (
        <div
          key={`attachment:${attachment.id}`}
          {...option}
          data-mention-kind="attachment"
          className={`composer-popup-row composer-popup-attachment${selected ? ' is-active' : ''}`}
          title={`${attachment.name} · Insert @${label}`}
        >
          {image ? <img src={attachment.previewUrl} alt="" draggable={false} /> :
            <FileText size={16} className="composer-popup-icon" aria-hidden="true" />}
          <span className="composer-popup-name mono">@{label}</span>
          <span className="composer-popup-badge">{attachmentKind(attachment)} · {position}</span>
          <span className="composer-popup-description">{formatImageSize(attachment.size)}</span>
        </div>
      );
    }
    if (item.kind === 'skill') {
      return (
        <div
          key={`skill:${item.skill.id}:${index}`}
          {...option}
          data-mention-kind="skill"
          data-skill-id={item.skill.id}
          data-skill-scope={item.skill.scope}
          className={`composer-popup-row composer-popup-skill${selected ? ' is-active' : ''}`}
          title={item.skill.scope === 'mcp' ? `MCP skill from ${item.skill.server} — inserts @${item.skill.id}`
            : `${item.skill.name} · ${item.skill.scope === 'project' ? 'project' : 'global'} skill — inserts @${item.skill.id}`}
        >
          <Sparkles size={13} className="composer-popup-icon" aria-hidden="true" />
          <span className="composer-popup-name mono">@{item.skill.id}</span>
          <span className="composer-popup-badge">{item.skill.scope === 'mcp' ? 'MCP' : 'Skill'}</span>
          {item.skill.scope === 'mcp'
            ? <span className="composer-popup-description">{item.skill.server}</span>
            : item.skill.description && <span className="composer-popup-description">{item.skill.description}</span>}
        </div>
      );
    }
    if (item.kind === 'agent') {
      const modeBadge = item.agent.mode === 'primary' ? 'Primary' : 'All';
      return (
        <div
          key={`agent:${item.agent.name}:${index}`}
          {...option}
          data-mention-kind="agent"
          data-agent-id={item.agent.name}
          className={`composer-popup-row composer-popup-agent${selected ? ' is-active' : ''}`}
          title={`${item.agent.name} — ${item.agent.description} · selects this agent for the chat (no @token inserted)`}
        >
          <Bot size={13} className="composer-popup-icon" aria-hidden="true" />
          <span className="composer-popup-name">{item.agent.name}</span>
          <span className="composer-popup-badge">{modeBadge}</span>
          {item.agent.description && (
            <span className="composer-popup-description">{item.agent.description}</span>
          )}
          <span className="composer-popup-hint">{agentModelBadge(item.agent, models)}</span>
        </div>
      );
    }
    if (item.kind === 'session') {
      const title = homeSessionTitle(item.session);
      const meta = sessionMentionMeta(item.session);
      const token = sessionMentionTarget(item.session.id) ?? item.session.id;
      return (
        <div
          key={`session:${item.session.id}:${index}`}
          {...option}
          data-mention-kind="session"
          data-session-id={item.session.id}
          className={`composer-popup-row composer-popup-session${selected ? ' is-active' : ''}`}
          title={`${title} — ${item.session.workspace_path} · inserts @${token}`}
        >
          <MessageSquare size={13} className="composer-popup-icon" aria-hidden="true" />
          <span className="composer-popup-session-title">{title}</span>
          <span className="composer-popup-session-meta">{meta}</span>
        </div>
      );
    }
    if (isCatalog(item)) {
      const Glyph = item.kind === 'project' ? Folder : Cpu;
      const hint = item.kind === 'project'
        ? 'Insert the project name as plain text. No path is shared or opened.'
        : 'Insert as plain text. The active model stays the same.';
      return (
        <div key={item.kind + ':' + index + ':' + item.text} {...option} data-mention-kind={item.kind}
          className={`composer-popup-row${selected ? ' is-active' : ''}`}
          aria-label={item.text} aria-description={hint} title={hint}
          onPointerDown={event => {
            catalogPress.current = null;
            if (event.button !== 0 || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
                !optionInView(event.currentTarget)) return;
            catalogPress.current = { owner: catalogOwner, row: event.currentTarget, id: item.id, text: item.text };
            option.onPointerDown(event);
          }}
          onPointerCancel={() => { catalogPress.current = null; }}
          onClick={event => {
            const press = catalogPress.current;
            catalogPress.current = null;
            if (event.button !== 0 || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
                (event.detail && (press?.owner !== catalogOwner || press.row !== event.currentTarget ||
                  press.id !== item.id || press.text !== item.text))) return;
            option.onClick(event);
          }}>
          <Glyph size={13} className="composer-popup-icon" aria-hidden="true" />
          <bdi data-catalog-text style={{ flex: 1, minWidth: 0, overflowWrap: 'anywhere' }}>{item.text}</bdi>
          <span className="composer-popup-hint">Text only</span>
        </div>
      );
    }
    const Icon = item.kind === 'directory' ? Folder : FileText;
    const open = item.kind === 'file' && openPaths.includes(item.path);
    return (
      <div
        key={`file:${item.path}:${index}`}
        {...option}
        data-mention-kind={item.kind}
        title={open ? item.path : undefined}
        className={`composer-popup-row composer-popup-file${selected ? ' is-active' : ''}`}
      >
        <Icon size={13} className="composer-popup-icon" aria-hidden="true" />
        <span className="composer-popup-path mono">{item.path}</span>
        {open && <span className="composer-popup-badge">{openFileTabs?.active === item.path ? 'Active' : 'Open'}</span>}
        {item.kind === 'directory' && <span className="composer-popup-hint">Tab to complete</span>}
      </div>
    );
  }

  return (
    <div className="composer-wrap" ref={wrapRef}>
      {/* A native modal must leave the top layer before the first attempt
          to focus the incoming permission prompt. */}
      {referenceRead && !permissionOpen && (
        <ReferencePicker
          workspacePath={workspacePath}
          sessionId={sessionId ?? null}
          read={referenceRead}
          finish={(file, directory) => finishReference(referenceRead, file, directory)}
        />
      )}
      {plusOpen && plusRef.current && (
        <PlusMenu
          anchor={plusRef.current}
          media={media?.input}
          attaching={plusBusy}
          contextEnabled={isTauri() ? contextEnabled : undefined}
          dictation={dictation.available}
          dictationHint={voiceKey?.label}
          onSelect={selectPlusAction}
          onClose={(restoreFocus) => closePlus(restoreFocus)}
        />
      )}
      {searching && (
        <PromptHistory
          editor={textareaRef}
          keymap={keymap}
          sessionFindOpen={sessionFindOpen}
          entries={historySearch.entries}
          onPreview={setHistoryPreview}
          onClose={closeHistory}
        />
      )}
      <span className="sr-only" aria-live="polite" aria-atomic="true">{changeHint}</span>
      {popupOpen && (
        <div
          ref={popupRef}
          onScroll={checkChoice}
          onWheel={(event) => { popupPointer.current = { x: event.clientX, y: event.clientY }; }}
          id={listId}
          className="composer-popup"
          style={{ maxHeight: popupMaxHeight }}
          role="listbox"
          aria-label={
            completingDirectory ? 'Workspace directories' : trigger?.kind === 'slash'
              ? 'Slash commands'
              : exactSession ? 'Mention session'
              : catalogRows.length ? 'Mention context or insert a name as plain text'
              : choices.length > 0 ? 'Mention attachments and workspace context'
              : showMentionSections
                ? mentionAgents.length > 0
                  ? 'Mention skills, agents, sessions and files'
                  : 'Mention skills, sessions and files'
                : 'Workspace files'
          }
          onMouseDown={(event) => event.preventDefault()}
        >
          {changeHint && (
            <div id={listId + '-changed'} className="composer-popup-empty" role="presentation">
              {changeHint}
            </div>
          )}
          {mentionEmpty ? (
            <div id={listId + "-empty"} className="composer-popup-empty" role="presentation">
              {mentionEmptyLabel(mentionSkills, mentionSessions, mentionAgents, choices.length > 0)}
              {noFileMatches && '. Press Esc to keep this as text.'}
            </div>
          ) : showMentionSections ? (
            mentionGroups.map((group) => (
              <div
                key={group.kind}
                className="composer-popup-group"
                role="group"
                aria-label={group.label}
              >
                <div className="composer-popup-section" role="presentation">
                  <span className="composer-popup-section-label">{group.label}</span>
                  <span className="composer-popup-section-count">{group.items.length}</span>
                </div>
                {group.items.map((item, offset) => renderRow(item, group.start + offset, offset + 1, group.items.length))}
              </div>
            ))
          ) : (
            items.map((item, index) => renderRow(item, index))
          )}
        </div>
      )}
      <form
        className={`composer-card${dragActive ? ' is-drop-target' : ''}`}
        onSubmit={handleSubmit}
        onPaste={handleComposerPaste}
        onDragEnter={handleDragEnter}
        onDragOver={handleDragOver}
        onDragLeave={handleDragLeave}
        onDrop={handleDrop}
        noValidate
        data-testid="composer-card"
      >
        <input
          ref={fileInputRef}
          className="sr-only"
          type="file"
          accept={IMAGE_ACCEPT}
          multiple
          tabIndex={-1}
          aria-hidden="true"
          onChange={handleBrowserFilePick}
        />
        <input
          ref={pdfInputRef}
          className="sr-only"
          type="file"
          accept={PDF_ACCEPT}
          multiple
          tabIndex={-1}
          aria-hidden="true"
          data-testid="composer-pdf-input"
          onChange={handleBrowserFilePick}
        />
        {dragActive && (
          <div className="composer-drop-hint" aria-hidden="true">
            Drop text, images, PDFs, audio or video to attach
          </div>
        )}
        <div className="composer-staged" ref={observeStaged}
          onFocusCapture={(event) => revealInComposer(event.currentTarget, document.activeElement)}>
          {quotes.length > 0 && (
            <div
              className="composer-quotes"
              role="group"
              aria-label={`${QUOTE_COPY.context} (${quotes.length} of ${MAX_QUOTES})`}
              data-testid="composer-quotes"
            >
              <div className="composer-quotes-head">
                <span className="composer-quotes-title">
                  <QuoteIcon size={12} strokeWidth={1.9} aria-hidden="true" />
                  {QUOTE_COPY.context}
                </span>
                <span
                  className="composer-quotes-count"
                  data-testid="composer-quotes-count"
                  aria-hidden="true"
                >
                  {quotes.length}/{MAX_QUOTES}
                </span>
                <button
                  type="button"
                  className="composer-quotes-clear"
                  onClick={onClearQuotes}
                  disabled={locked}
                  aria-label={QUOTE_COPY.clearAll}
                  title="Remove all quotes"
                >
                  {QUOTE_COPY.clearAll}
                </button>
              </div>
              {quotes.map((quote) => (
                <div
                  key={quote.id}
                  className="composer-quote"
                  data-editing={quote.commentDraft !== undefined || undefined}
                  data-testid="composer-quote"
                  data-quote-role={quote.role}
                  data-quote-detail={quote.detail}
                  data-quote-id={quote.id}
                  role="group"
                  aria-label={quoteSourceLabel(quote.role, quote.detail)}
                >
                  <div className="composer-quote-head">
                    <span className="composer-quote-source">
                      <QuoteIcon size={11} strokeWidth={1.9} aria-hidden="true" />
                      <span title={quoteSourceLabel(quote.role, quote.detail)}>
                        {quoteSourceLabel(quote.role, quote.detail)}
                      </span>
                    </span>
                    <QuoteLocation quote={quote} checks={sourceChecks} onFile={onRevealSource}
                      onReview={onRevealReview} disabled={locked || quoteCommentLocked || editingComment} />
                    {onQuoteComment && quote.commentDraft === undefined && (
                      <button type="button" className="composer-quote-action composer-quote-note"
                        title={quote.comment ? 'Edit comment' : 'Add comment'}
                        aria-label={quote.comment ? 'Edit comment' : 'Add comment'}
                        disabled={locked || quoteCommentLocked || editingComment}
                        onClick={() => {
                          if (onQuoteComment(quote, { type: 'open' })) setDismissed(true);
                        }}>
                        {quote.comment ? <Pencil size={13} aria-hidden /> : <MessageSquare size={13} aria-hidden />}
                        <span>{quote.comment ? 'Edit comment' : 'Add comment'}</span>
                      </button>
                    )}
                    <button
                      type="button"
                      className="composer-quote-remove"
                      aria-label={QUOTE_COPY.remove}
                      title={QUOTE_COPY.remove}
                      data-testid="composer-quote-remove"
                      disabled={locked}
                      onClick={() => onRemoveQuote(quote.id)}
                    >
                      <X size={12} strokeWidth={2} aria-hidden="true" />
                    </button>
                  </div>
                  <QuotePreview quote={quote} checks={sourceChecks} onKeep={onKeepSourceQuote} controlKey={holdKey}
                    disabled={locked || quoteCommentLocked || editingComment} />
                  {onQuoteComment && quote.commentDraft !== undefined ? (
                    <QuoteCommentEditor
                      project={commentProject}
                      quote={quote}
                      disabled={locked || quoteCommentLocked}
                      spellcheck={spellcheck}
                      onChange={(action) => {
                        if (onQuoteComment(quote, action) && (action.type === 'save' || action.type === 'cancel')) {
                          textareaRef.current?.focus({ preventScroll: true });
                        }
                      }}
                    />
                  ) : quote.comment && (
                    <div className="composer-quote-comment" title={quote.comment}>{quote.comment}</div>
                  )}
                </div>
              ))}
            </div>
          )}
          {workspaceReview && <WorkspaceContextReview review={workspaceReview} permissionOpen={permissionOpen} />}
          {attachmentBusy !== null && !workspaceReview && (
            <div
              className="composer-image-busy"
              role="status"
              data-testid="composer-image-busy"
            >
              <span className="thinking-dots" aria-hidden="true">
                <span />
                <span />
                <span />
              </span>
              <span>{attachmentBusy === 'context' ? 'Reading local context…' :
                attachmentBusy === 'recording' ? 'Checking recording…' :
                attachmentBusy === 'document' ? 'Reading PDF…' : 'Optimizing image…'}</span>
            </div>
          )}
          {(attachments.length > 0 || (hasQuotes && hold)) && (
            <div
              className="composer-attachments"
              role="group"
              aria-label={attachments.length ? `Attached files (${attachments.length} of ${MAX_ATTACHMENT_COUNT})` : 'Hold a quoted follow-up'}
              data-testid={attachments.length ? 'composer-attachments' : 'composer-quote-hold'}
            >
              {hold && (
                <span className="composer-hold" key={holdKey}>
                  <HeldControl className="button" aria-describedby={holdHint}
                    title={hasQuotes ? 'Keep this draft and its quotes in this window for manual review'
                      : 'Keep this draft and its attachments in this window for manual review'}
                    onClick={() => { if (!reader.current && currentPrompt()) onHold(); }}>
                    Hold for review
                  </HeldControl>
                  {!hasQuotes && onQueueFiles && <HeldControl className="button" aria-describedby={holdHint}
                    title="Send with these files when this turn completes in the current chat"
                    onClick={() => { if (!reader.current && currentPrompt()) onQueueFiles(); }}>
                    Queue after turn
                  </HeldControl>}
                  <span id={holdHint}>Lost on close or reload</span>
                  {attachments.length > 0 && attachmentCount}
                </span>
              )}
              {choices.map(({ attachment, label, position }) =>
                !isPendingImage(attachment) ? (
                  <div
                    className="composer-attachment composer-attachment-document"
                    key={attachment.id}
                    data-testid={isPendingContext(attachment) ? 'composer-local-context' :
                      isPendingRecording(attachment) ? 'composer-recording' : 'composer-document'}
                    data-kind={isPendingContext(attachment) ? 'context' :
                      isPendingRecording(attachment) ? recordingKind(attachment.media_type) : 'document'}
                    data-pasted={isPendingContext(attachment) && attachment.pasted || undefined}
                  >
                    {isPendingContext(attachment) ? (
                      <button type="button" className="composer-context-button"
                        aria-label={'Review ' + label} title={'Review ' + attachment.name}
                        aria-expanded={previewFile === attachment}
                        aria-controls={previewFile === attachment ? previewId : undefined}
                        onClick={(event) => setPreview(previewFile === attachment ? null :
                          { id: attachment.id, button: event.currentTarget })}>
                        {attachment.media_type === 'text/plain' ? <FileText size={14} /> : <Folder size={14} />}
                        Review
                      </button>
                    ) : (
                      <span className="composer-document-icon" aria-hidden="true">
                        {isPendingRecording(attachment) ?
                          recordingKind(attachment.media_type) === 'audio' ? <FileAudio size={18} /> : <FileVideo size={18} /> :
                          <FileText size={18} strokeWidth={1.7} />}
                      </span>
                    )}
                    <span className="composer-attachment-meta">
                      {attachmentButton(choices[position - 1])}
                      <span className="composer-attachment-size">
                        {isPendingContext(attachment) && attachment.pasted ? 'Pasted text' : attachmentKind(attachment)}
                        {' · '}{formatImageSize(attachment.size)}
                      </span>
                    </span>
                    <button
                      type="button"
                      className="composer-attachment-remove"
                      aria-label={`Remove ${label}`}
                      title={'Remove ' + attachmentKind(attachment)}
                      disabled={locked || composing || attachmentBusy !== null}
                      onMouseDown={(event) => event.preventDefault()}
                      onClick={() => removeAttachment(attachment.id)}
                    >
                      <X size={12} strokeWidth={2} aria-hidden="true" />
                    </button>
                  </div>
                ) : (
                  <div
                    className="composer-attachment"
                    key={attachment.id}
                    data-testid="composer-attachment"
                    data-kind="image"
                  >
                    <img
                      className="composer-attachment-thumb"
                      src={attachment.previewUrl}
                      alt={attachment.name}
                      draggable={false}
                    />
                    <span className="composer-attachment-meta">
                      {attachmentButton(choices[position - 1])}
                      <span className="composer-attachment-size">
                        {formatImageSize(attachment.size)}
                      </span>
                      {attachment.optimization && (
                        <span
                          className="composer-attachment-note"
                          data-testid="composer-attachment-note"
                          title={imageOptimizationSummary(
                            attachment.optimization,
                            attachment.size,
                            attachment.media_type,
                          )}
                        >
                          {imageOptimizationNote(attachment.optimization, attachment.size)}
                        </span>
                      )}
                    </span>
                    <button
                      type="button"
                      className="composer-attachment-remove"
                      aria-label={`Remove ${label}`}
                      title="Remove image"
                      disabled={locked || composing || attachmentBusy !== null}
                      onMouseDown={(event) => event.preventDefault()}
                      onClick={() => removeAttachment(attachment.id)}
                    >
                      <X size={12} strokeWidth={2} aria-hidden="true" />
                    </button>
                  </div>
                ),
              )}
              {!hold && attachmentCount}
            </div>
          )}
          {previewFile && isPendingContext(previewFile) &&
            <AttachmentContext key={previewFile.id} file={previewFile} id={previewId} close={closePreview}
              controls={previewFile.pasted ? <PastedTextTools owner={pasteOwner} text={previewFile.data}
                disabled={locked || composing || !!attachmentBusy || !!plusBusy || local || editingComment || dictation.recording}
                linked={!!previewFile.mentions?.length}
                insert={() => {
                  const field = textareaRef.current;
                  if (!pasteReady(field) || !attachments.includes(previewFile) || previewFile.mentions?.length) return;
                  insertPaste(field, previewFile.data, { start: field.selectionStart, end: field.selectionEnd }, previewFile);
                }} /> : undefined} />}
          {media && (media.blocked || media.warning) && (
            <div id={mediaId} className="composer-media-review" role={media.blocked ? 'alert' : 'status'}>
              <div>
                {media.blocked && <span className="composer-media-conflict">{media.blocked}</span>}
                {media.warning && <span className="composer-media-warning">{media.warning}</span>}
              </div>
              {!media.command && visibleModels.length > 1 && (
                <button type="button" className="button button-quiet"
                  disabled={!!selectionBlocked || selectionBusy || cancelling || locked || modelBusy || modelPickerOpen}
                  onClick={onOpenModelPicker}>
                  Change model
                </button>
              )}
            </div>
          )}
          {draftInfo && <ComposerDraftSize owner={pasteOwner} id={sizeId} info={draftInfo} value={value} expanded={!compact}
            toggle={() => {
              setExpandedOwner(compact ? pasteOwner : null);
              textareaRef.current?.focus({ preventScroll: true });
            }} />}
        </div>
        {/* Keep the list still under the pointer when a fresh hover restores
            file review. A retired choice has no path or actionable shortcut. */}
        {popupOpen && popupChoice?.scrolled === 'preview' && fileSearch.review &&
          items.some(item => item.kind === 'file') && <div className="composer-workspace-review">
            <bdi>Choose a file to review</bdi>
            <button type="button" className="button button-quiet" disabled>
              {fileSearch.lines ? 'Review lines' : 'Review file'}
            </button>
          </div>}
        {reviewPath && <div className="composer-workspace-review">
          <bdi className="mono" title={workspaceMentionLabel(reviewPath, fileSearch.lines)}>
            {workspaceMentionLabel(reviewPath, fileSearch.lines)}
          </bdi>
          <button type="button" className="button button-quiet" ref={reviewButton}
            id={sizeId + '-review'} aria-haspopup="dialog"
            aria-description={'Preview ' + workspaceMentionLabel(reviewPath, fileSearch.lines) + ' before attaching.'}
            aria-keyshortcuts={reviewShortcut ? 'F4' : undefined}
            onKeyDown={event => {
              if (event.key === 'Escape' || (event.key === 'Tab' && !event.shiftKey)) {
                event.preventDefault();
                event.stopPropagation();
                textareaRef.current?.focus({ preventScroll: true });
              } else if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
            }}
            onPointerDown={event => {
              reviewPress.current = event.button === 0 && fileSearch.review
                ? { request: fileSearch.review, path: reviewPath } : null;
            }}
            onMouseDown={event => event.preventDefault()}
            onBlur={event => { if (event.relatedTarget !== textareaRef.current) leaveFileSearch(); }}
            onClick={event => {
              const pressed = reviewPress.current;
              reviewPress.current = null;
              if (!event.detail || (pressed?.request === fileSearch.review && pressed?.path === reviewPath)) {
                reviewWorkspaceFile();
              }
            }}>
            {fileSearch.lines ? 'Review lines' : 'Review file'}
            {reviewShortcut && <kbd aria-hidden="true">F4</kbd>}
          </button>
        </div>}
        <textarea
          key={editorKey}
          ref={bindEditor}
          id={sizeId + '-field'}
          className="composer-input"
          data-compact={compact || undefined}
          data-history-recall={historyCursor !== null || undefined}
          onCopy={copyMentions}
          onCut={copyMentions}
          data-native-size={nativeSize || undefined}
          aria-describedby={[
            draftInfo ? sizeId : null,
            fallbackId,
            media?.blocked || media?.warning ? mediaId : null,
            changeHint ? listId + '-changed' : null,
            mentionEmpty ? listId + '-empty' : null,
            reviewPath ? sizeId + '-review' : null,
          ].filter(Boolean).join(' ') || undefined}
          rows={1}
          // Preview only in the placeholder. The DOM value, draft, send
          // state and history cursor stay untouched until a choice is made.
          placeholder={searching && historyPreview ? historyPreview : placeholder}
          data-history-preview={searching && !!historyPreview || undefined}
          aria-label="Prompt"
          aria-autocomplete="list"
          aria-expanded={popupOpen}
          aria-controls={popupOpen ? listId : undefined}
          aria-activedescendant={
            popupOpen && !changedChoice && items.length > 0 ? `${listId}-option-${active}` : undefined
          }
          aria-keyshortcuts={[keys.aria, voiceReady?.aria, canSearch && 'Shift+ArrowUp', reviewShortcut && 'F4',
            queueEdit && ariaKeyshortcutsForChord('Mod+ArrowUp', keymap.isMac),
            popupOpen && items.length > 0 && pickerAliases(keymap)].filter(Boolean).join(' ') || undefined}
          title={[queueReview || quoteOnlyHold ? busyHint : busy ? keys.promptBusy : keys.promptIdle,
            voiceReady && voiceReady.label + ' · Tap to toggle dictation or hold to talk', historyCount > 0 && !popupOpen &&
            (historyCursor === null ? '↑ at the start recalls sent prompts' : '↑ or ↓ at either end moves through sent prompts'),
            canSearch && 'Shift+↑ searches sent prompts',
            queueEdit && formatChord('Mod+ArrowUp', keymap.isMac) + ' edits the first queued prompt'].filter(Boolean).join(' · ')}
          spellCheck={!local && spellcheck}
          autoComplete={local ? 'off' : undefined}
          autoCorrect={local ? 'off' : undefined}
          value={value}
          data-composing={composing || undefined}
          onCompositionStart={() => { draftEditing?.forget(); mentionMove.current = null; setComposing(true); }}
          onCompositionEnd={() => {
            // A cancelled composition may restore the same text at a
            // different caret, without a final change or select event.
            syncCaret();
            fileSearch.arm('composition');
            mcpSkills.arm();
            setComposing(false);
          }}
          onInput={(event) => {
            mentionMove.current = null;
            // Replacing a selection with identical clipboard text generates
            // an input event, but React may suppress the unchanged onChange.
            if (locked || mediaEdit.current || event.currentTarget.value !== value) return;
            const before = beforeInput.current;
            const pending = directoryBefore.current;
            directoryBefore.current = null;
            const inputType = pending?.inputType || (event.nativeEvent as InputEvent).inputType;
            if (inputType?.startsWith('insertFrom')) draftEditing?.forget();
            if (inputType?.startsWith('insertFrom') || inputType?.startsWith('history')) fileSearch.clear();
            if (before?.value === value && before.start !== before.end) {
              beforeInput.current = null;
              attachmentHistory.clear();
              editPrompt(value, before);
            } else if (value.trimStart().startsWith('/') && inputType &&
                !['insertText', 'insertCompositionText', 'insertFromComposition'].includes(inputType)) {
              onChange(value, undefined, { before: value, inputType, selection: pending?.selection });
            }
          }}
          onChange={(event) => {
            const textarea = event.currentTarget;
            if (locked) {
              const type = (event.nativeEvent as InputEvent).inputType;
              const before = directoryBefore.current;
              directoryBefore.current = beforeInput.current = null;
              // Native text input must own both sides of the edit. A paste
              // fallback can emit an insertText event without beforeinput.
              if (typingOnly && refreshTextInput(type) && before?.before === value &&
                  refreshTextInput(before.inputType)) {
                draftEditing?.forget();
                refreshInput?.(textarea.value);
              }
              return;
            }
            if (mediaEdit.current) {
              if (textarea.value === mediaEdit.current.operation.value) publishMediaEdit();
              return;
            }
            const before = beforeInput.current;
            beforeInput.current = null;
            const pending = directoryBefore.current;
            directoryBefore.current = null;
            const type = (event.nativeEvent as InputEvent).inputType;
            const undo = type === 'historyUndo';
            const redo = type === 'historyRedo';
            const inputType = !type || type === 'insertText' ? pending?.inputType || type || '' : type;
            const edit = {
              before: value, caret: textarea.selectionStart, inputType,
              selection: pending?.before === value ? pending.selection : undefined,
            };
            if (undo || redo) fileSearch.clear();
            else fileSearch.arm(edit);
            if (!inputType || inputType === 'insertText' || inputType === 'insertFromComposition' ||
                inputType.startsWith('deleteContent')) mcpSkills.arm();
            else mcpSkills.clear();
            setDismissed(undo || redo);
            setCaret(textarea.selectionStart);
            if (undo || redo) {
              if (replayMedia(redo, textarea.value)) return;
              attachmentHistory.clear();
            }
            // Chromium may omit beforeinput on a history command. WebKit
            // may deliver several. Only cross already observed boundaries.
            const prior = edit.selection;
            const isolated = mixedEditHistory(textarea);
            if ((draftEditing || isolated) && (prior || undo || redo) && !composing && !attachments.length &&
                !(event.nativeEvent as InputEvent).isComposing && currentPrompt?.() &&
                textarea === document.activeElement && editablePrompt(textarea)) {
              const from = { text: value, start: prior?.start ?? 0, end: prior?.end ?? 0,
                direction: pending?.direction ?? 'none' };
              const to = { text: textarea.value, start: textarea.selectionStart, end: textarea.selectionEnd,
                direction: textarea.selectionDirection };
              draftEditing?.observe(from, to, inputType, event.timeStamp);
              if (isolated && prior && !undo && !redo && !before && historyCursor === null) {
                attachmentHistory.recordTyping(from, to, attachments, inputType, event.timeStamp);
                if (textarea.value.trimStart().startsWith('/')) onChange(textarea.value, undefined, edit);
                else onChange(textarea.value);
                return;
              }
            } else draftEditing?.forget();
            editPrompt(textarea.value, before?.value === value ? before : undefined, textarea.selectionStart, edit);
          }}
          onKeyDown={event => {
            handleKeydown(event);
            const field = event.currentTarget;
            if (mcpSkillSignal !== undefined && !event.defaultPrevented && !locked && !composing &&
                !event.nativeEvent.isComposing && event.keyCode !== 229 && !event.getModifierState('AltGraph') &&
                !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey &&
                ['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key) && currentPrompt?.()) {
              if (!event.repeat || mentionMove.current?.key !== event.key) mentionMove.current = {
                field, key: event.key, owner: searchOwner, start: field.selectionStart, end: field.selectionEnd,
              };
            } else mentionMove.current = null;
          }}
          onKeyUp={event => {
            if (event.key === 'Enter') pathEnter.current = false;
            // A deliberate caret move can reopen a token before an untouched
            // suffix. Programmatic selection restores must not request rows.
            const move = mentionMove.current;
            mentionMove.current = null;
            const field = event.currentTarget;
            if (move && move.key === event.key && move.field === field && move.owner === searchOwner &&
                !composing && !event.nativeEvent.isComposing && event.keyCode !== 229 && currentPrompt?.() &&
                (move.start !== field.selectionStart || move.end !== field.selectionEnd)) {
              syncCaret();
              mcpSkills.arm();
            }
          }}
          onSelect={syncCaret}
          onClick={() => {
            syncCaret();
            fileSearch.arm();
            mcpSkills.arm();
          }}
          onBlur={event => {
            pathEnter.current = false;
            mentionMove.current = null;
            mcpSkills.clear('blur');
            if (!reviewButton.current || event.relatedTarget !== reviewButton.current) leaveFileSearch();
          }}
          disabled={locked && !keepFocusWhileLocked}
          readOnly={locked && keepFocusWhileLocked && !typingOnly}
          aria-disabled={(locked && !typingOnly) || undefined}
        />
        {dictation.status && (
          <DictationControls
            controls={dictation.controls}
            shortcut={voiceKey}
            status={dictation.status}
            finish={dictation.finish}
            cancel={dictation.cancel}
          />
        )}
        {canUndoDictation && (
          <button type="button" className="button button-quiet composer-dictation-undo" onClick={undoDictation}>
            <Undo2 size={13} aria-hidden="true" />
            Undo dictation
          </button>
        )}
        {fallbackId && (
          <div id={fallbackId} className="composer-mcp-hint" role="status">
            <Cpu size={14} aria-hidden="true" />
            <span className="composer-media-warning">Saved model unavailable. Check the model below before sending.</span>
          </div>
        )}
        {agentMissing && (
          <div className="composer-mcp-hint" role="status">
            <Bot size={14} aria-hidden="true" />
            <span>{UNAVAILABLE_AGENT}</span>
          </div>
        )}
        {setup && !setup.bare && (
          <div className="composer-mcp-hint" role="status">
            <span className="composer-popup-badge">Local</span>
            <span>{setup.action === 'secret'
              ? 'Use /secret [NAME]. Enter the value only in the masked dialog.'
              : 'Use /connect without arguments. Add your key in provider setup.'}</span>
          </div>
        )}
        {turn && (
          <div className="composer-mcp-hint" role="status">
            <span className="composer-popup-badge">Local</span>
            <span>{busy ? 'Finish the running turn first.' : turn === 'undo'
              ? 'Review the last turn and its files before undoing.'
              : 'Review the messages and files before restoring.'}</span>
          </div>
        )}
        {goal && (
          <div className="composer-mcp-hint" role="status">
            <span className="composer-popup-badge">Goal</span>
            <span>Review before starting. This command stays out of the queue.</span>
          </div>
        )}
        {aside && (
          <div className="composer-mcp-hint" role="status">
            <span className="composer-popup-badge">Side question</span>
            <span>Review separately. Your chat, queue and attachments stay here.</span>
          </div>
        )}
        {!local && mcpPromptHint && (
          <div
            className={`composer-mcp-hint${mcpPromptHint.error ? ' is-error' : ''}`}
            role="status"
            data-testid="composer-mcp-hint"
            title={mcpPromptHint.error ?? `MCP prompt · ${mcpPromptHint.title}`}
          >
            <span className="composer-popup-badge">MCP</span>
            <span className="composer-mcp-hint-title mono">{mcpPromptHint.title}</span>
            <span className="composer-mcp-hint-usage mono">{mcpPromptHint.usage}</span>
            {mcpPromptHint.error !== null && (
              <span className="composer-mcp-hint-error" role="alert">
                {mcpPromptHint.error}
              </span>
            )}
          </div>
        )}
        <div className="composer-toolbar">
          <div className="composer-toolbar-main">
            <button
              ref={plusRef}
              type="button"
              className="icon-button composer-plus"
              aria-label="Add to prompt"
              aria-haspopup="menu"
              aria-expanded={plusOpen}
              aria-controls={plusOpen ? PLUS_MENU_ID : undefined}
              title={dictation.available ? 'Add commands, context, files or dictation' :
                'Add commands, context, files, images, PDFs, audio or video'}
              disabled={locked || dictation.recording || plusBusy !== null || attachmentBusy !== null}
              onClick={() => {
                if (plusOpen) {
                  closePlus();
                } else {
                  setDismissed(true);
                  setPlusOpen(true);
                }
              }}
            >
              {plusBusy !== null ? (
                <Spinner size={13} />
              ) : (
                <Plus size={16} strokeWidth={1.8} aria-hidden="true" />
              )}
            </button>
            {showAgents && (
              <div className={`composer-agent${agent === 'build' ? '' : ' is-custom'}`} ref={agentRef}>
                <button
                  ref={agentTriggerRef}
                  type="button"
                  className="composer-agent-trigger"
                  aria-haspopup="menu"
                  aria-expanded={agentOpen}
                  aria-controls={agentOpen ? agentMenuId : undefined}
                  aria-label={`Agent: ${agentLabel}`}
                  aria-keyshortcuts={agentMissing ? undefined : ariaShortcuts?.cycleAgent}
                  title={agentTitle}
                  data-testid="composer-agent-trigger"
                  data-agent={agentMissing ? undefined : agent}
                  disabled={agentPickerDisabled}
                  onClick={() => {
                    if (agentOpen) closeAgent(false);
                    else openAgentMenu('first');
                  }}
                  onKeyDown={handleAgentTriggerKeyDown}
                >
                  <Bot size={13} strokeWidth={1.9} aria-hidden="true" />
                  <span className="composer-agent-label">{agentLabel}</span>
                  <ChevronDown size={12} aria-hidden="true" />
                </button>
                {agentOpen && (
                  <div
                    id={agentMenuId}
                    className="composer-agent-menu"
                    style={menuPosition}
                    role="menu"
                    aria-label="Agent"
                    onKeyDown={handleAgentMenuKeyDown}
                  >
                    {agentOptions.map((option) => {
                      const selected = agent === option.id;
                      return (
                        <button
                          key={option.id}
                          type="button"
                          role="menuitemradio"
                          aria-checked={selected}
                          data-agent-option={option.id}
                          className={`composer-agent-option${selected ? ' is-active' : ''}`}
                          onClick={() => chooseAgent(option.id)}
                          title={`${option.label} · ${option.badge} — ${option.description}`}
                        >
                          <span className="composer-agent-option-top">
                            <span className="composer-agent-option-label">{option.label}</span>
                            <span className="composer-agent-option-badge">{option.badge}</span>
                            {selected && <Check size={13} aria-hidden="true" />}
                          </span>
                          <span className="composer-agent-option-desc">{option.description}</span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
            {mode !== 'build' && (
              <span
                className="composer-readonly-note"
                role="note"
                aria-label={mode === 'plan' ? 'Plan · Read-only' : 'Read-only'}
                title={mode === 'plan' ? 'Plan sessions run read-only' : 'Subagent sessions run read-only in Explore mode'}
              >
                {mode === 'plan' ? <>Plan<span> · Read-only</span></> : (
                  <>
                    <LockKeyhole className="composer-compact-icon" size={13} aria-hidden="true" />
                    <span>Read-only</span>
                  </>
                )}
              </span>
            )}
            {mode !== 'build' && onEnableEditing && (
              <button
                type="button"
                className="button button-quiet composer-enable-editing"
                disabled={
                  enableEditingDisabled || busy || cancelling || locked || modePending ||
                  agentPending || modelBusy || modelPickerOpen || reasoningPending || queuedCount > 0
                }
                aria-label={modePending ? 'Enabling…' : 'Enable editing'}
                onClick={onEnableEditing}
                title={queuedCount > 0
                  ? 'Finish or remove queued prompts before enabling editing'
                  : 'Allow editing in this chat with the current access settings'}
              >
                <Pencil className="composer-compact-icon" size={14} aria-hidden="true" />
                <span>{modePending ? 'Enabling…' : 'Enable editing'}</span>
              </button>
            )}
            <button
              type="button"
              className="button composer-model-trigger"
              aria-haspopup="dialog"
              aria-expanded={modelPickerOpen}
              aria-label={`Model: ${modelLabel}`}
              aria-description={modelId || undefined}
              aria-describedby={fallbackId}
              aria-keyshortcuts={ariaShortcuts?.pickModel}
              title={modelId ? modelLabel + ' · ' + modelId : 'No model selected'}
              data-testid="composer-model-button"
              disabled={!!selectionBlocked || selectionBusy || cancelling || modelBusy || locked}
              onClick={onOpenModelPicker}
            >
              <Cpu className="composer-compact-icon" size={15} aria-hidden="true" />
              <span className="composer-model-label">{modelLabel}</span>
              <ChevronDown size={14} aria-hidden="true" />
            </button>
            {onToggleFast && (
              <button
                type="button"
                className="button composer-speed"
                aria-label="Fast mode"
                aria-pressed={!!fastArmed}
                aria-haspopup={fastArmed ? undefined : 'dialog'}
                title={fastBlocked ?? (fastArmed
                  ? 'Return to standard speed. Fast applies to one direct prompt only.'
                  : 'Review Fast mode for one turn at an estimated 2× cost')}
                disabled={!!fastBlocked || busy || cancelling || modelBusy || modelPickerOpen || locked}
                onClick={() => onToggleFast()}
              >
                <Zap size={14} aria-hidden="true" /><span>{fastArmed ? 'Fast · 1 turn' : 'Standard'}</span>
              </button>
            )}
            {reasoningVariants.length > 1 && (
              <div className="composer-reasoning">
                <Brain className="composer-compact-icon" size={14} aria-hidden="true" />
                <Dropdown
                  key={reasoningOwner}
                  label="Reasoning variant"
                  className="composer-variant-dropdown"
                  value={reasoningEffort ?? 'default'}
                  options={reasoningVariants.map(
                    (variant) => [variant.id, variant.label] as const,
                  )}
                  triggerLabel={reasoningPending ? 'Applying…' : undefined}
                  onChange={(next) =>
                    onReasoningEffort(next === 'default' ? null : (next as ReasoningEffort))
                  }
                  disabled={reasoningDisabled || reasoningPending || selectionBusy || cancelling || modelBusy || locked || modelPickerOpen}
                  title={
                    reasoningPending
                      ? 'Applying reasoning variant…'
                      : reasoningEffort === 'persistent'
                        ? 'Persistent asks the model to follow through and verify within the turn limit. It may use more tokens.'
                        : `Reasoning effort: ${reasoningEffort ?? 'default'} · ${modelId}`
                  }
                />
              </div>
            )}
            <div
              className={`composer-access${accessMode === 'acceptAll' ? ' is-accept-all' : ''}${
                mode === 'explore' ? ' is-readonly' : ''
              }`}
              ref={accessRef}
            >
              <button
                ref={accessTriggerRef}
                type="button"
                className="composer-access-trigger"
                aria-haspopup="menu"
                aria-expanded={accessOpen}
                aria-controls={accessOpen ? accessMenuId : undefined}
                aria-label={`Access mode: ${accessModeLabel(accessMode)}`}
                title={
                  mode === 'explore'
                    ? 'Explore subagent sessions run read-only'
                    : `Access mode — ${accessModeDescription(accessMode)}`
                }
                data-testid="composer-access-trigger"
                data-access-mode={accessMode}
                disabled={accessControlDisabled()}
                onClick={() => {
                  if (accessOpen) closeAccess(false);
                  else openAccessMenu('first');
                }}
                onKeyDown={handleAccessTriggerKeyDown}
              >
                {accessMode === 'acceptAll' ? (
                  <ShieldAlert size={13} strokeWidth={1.9} aria-hidden="true" />
                ) : accessMode === 'acceptEdits' ? (
                  <ShieldCheck size={13} strokeWidth={1.9} aria-hidden="true" />
                ) : (
                  <Shield size={13} strokeWidth={1.9} aria-hidden="true" />
                )}
                <span className="composer-access-label">{accessModeLabel(accessMode)}</span>
                {accessMode === 'acceptAll' && (
                  <span className="composer-access-dot" aria-hidden="true" />
                )}
                <ChevronDown size={12} aria-hidden="true" />
              </button>
              {accessOpen && (
                <div
                  id={accessMenuId}
                  className="composer-access-menu"
                  style={menuPosition}
                  role="menu"
                  aria-label="Access mode"
                  onKeyDown={handleAccessMenuKeyDown}
                >
                  {ACCESS_MODE_OPTIONS.map((option) => {
                    const selected = accessMode === option.value;
                    return (
                      <button
                        key={option.value}
                        type="button"
                        role="menuitemradio"
                        aria-checked={selected}
                        data-access-option={option.value}
                        className={`composer-access-option${selected ? ' is-active' : ''}${
                          option.value === 'acceptAll' ? ' is-accept-all' : ''
                        }`}
                        onClick={() => chooseAccess(option.value)}
                      >
                        <span className="composer-access-option-top">
                          <span className="composer-access-option-label">{option.label}</span>
                          {selected && <Check size={13} aria-hidden="true" />}
                        </span>
                        <span className="composer-access-option-desc">{option.description}</span>
                      </button>
                    );
                  })}
                  {onWorkspaceAccess && (
                    <button type="button" role="menuitem" aria-haspopup="dialog"
                      className="composer-access-option workspace-access-menu"
                      disabled={!!workspaceAccessBlocked} onClick={() => {
                        closeAccess(false);
                        onWorkspaceAccess();
                      }}>
                      <span className="composer-access-option-top">Workspace auto-accept…</span>
                      <span className="composer-access-option-desc">{workspaceAccessBlocked ?? workspaceAccessLabel}</span>
                    </button>
                  )}
                </div>
              )}
            </div>
          </div>
          <div className="composer-actions">
            {busy ? (
              <>
                {onBackgroundShells && (
                  <button type="button" className="button composer-queue composer-background" key={backgroundShellKey}
                    disabled={locked || cancelling || backgroundShellPending} onClick={onBackgroundShells}
                    aria-label="Move commands to background"
                    aria-keyshortcuts={backgroundShellShortcut ? 'Control+B' : undefined}
                    title={backgroundShellShortcut ? 'Move commands to background · Ctrl+B' : 'Move commands to background'}>
                    <ArrowDownToLine size={14} aria-hidden="true" />
                  </button>
                )}
                {review ? (
                  <button type="button" className="button composer-queue" onClick={() => onSend()}
                    disabled={!!turn || locked || cancelling || !!attachmentBusy || !!plusBusy}
                    aria-label={review} title={review}>
                    <MessageSquare size={14} aria-hidden="true" />
                    <span>Review</span>
                  </button>
                ) : steerBehavior ? (
                  <button
                    type="button"
                    className="button composer-queue composer-steer"
                    onClick={() => onSteer()}
                    disabled={locked || !hasText || !!attachmentBusy || !!plusBusy}
                    aria-label="Steer the running turn"
                    aria-keyshortcuts={keys.sendAria}
                    title={
                      attachments.length > 0
                        ? queueErrors.steer
                        : onBackgroundShells
                          ? `${keys.busyTitle} · Running commands can continue in the background`
                          : keys.busyTitle
                    }
                  >
                    <CornerDownRight size={14} strokeWidth={1.8} aria-hidden="true" />
                    <span>Steer</span>
                  </button>
                ) : (
                  <button
                    type="button"
                    className="button composer-queue"
                    onClick={() => onQueue()}
                    disabled={locked || !hasText || queueFull || !!attachmentBusy || !!plusBusy}
                    aria-label={queueFull ? 'Queue full' : 'Queue follow-up'}
                    aria-keyshortcuts={keys.sendAria}
                    title={
                      queueFull
                        ? `Queue is full (${MAX_QUEUE_ITEMS})`
                        : attachments.length > 0
                          ? queueErrors.busy
                          : keys.busyTitle
                    }
                  >
                    <ListPlus size={14} strokeWidth={1.8} aria-hidden="true" />
                    <span>Queue</span>
                  </button>
                )}
                <button
                  type="button"
                  className="button button-danger-quiet composer-stop"
                  onKeyDown={guardStopKey}
                  onClick={onCancel}
                  disabled={cancelling}
                  aria-label={cancelling ? 'Stopping…' : 'Stop'}
                  title="Stop the active turn"
                >
                  {cancelling ? (
                    <Spinner size={13} />
                  ) : (
                    <Square size={10} fill="currentColor" aria-hidden="true" />
                  )}
                </button>
              </>
            ) : (
              <button
                type="submit"
                className="button button-primary composer-send"
                disabled={!canSend || locked || attachmentBusy !== null || !!media?.blocked}
                aria-label={review ?? 'Send prompt'}
                title={review ?? (agentMissing ? UNAVAILABLE_AGENT : editingComment ? 'Save or cancel the quote comment first' :
                  media?.blocked ?? (keys.send + ' · Shift-click to send in place'))}
                aria-description={review ? undefined : 'Shift-click to keep your place in the chat'}
                aria-keyshortcuts={keys.sendAria}
                onClick={(event) => {
                  if (!event.shiftKey) return;
                  event.preventDefault();
                  if (event.button === 0 && !event.currentTarget.closest('[inert]') &&
                      hasText && !busy && !locked && !cancelling && canSend &&
                      !attachmentBusy && !reader.current && !media?.blocked) onSend('in-place');
                }}
              >
                {review ? <MessageSquare size={16} aria-hidden="true" /> :
                  <ArrowUp size={16} strokeWidth={2.2} aria-hidden="true" />}
              </button>
            )}
          </div>
        </div>
      </form>
      {(showProjectRow || busy || locked || goalIndicator) && (
        <div
          className={`composer-meta${
            showProjectRow || (busy && !locked) ? '' : ' is-status-only'
          }`}
        >
          {showProjectRow && (
            <div className="composer-project">
              <button
                type="button"
                className="project-switcher composer-project-switcher"
                aria-haspopup="menu"
                aria-expanded={projectMenuOpen}
                aria-controls={projectMenuOpen ? PROJECT_MENU_ID : undefined}
                aria-label={`Switch project. Current project: ${projectName}`}
                title={workspacePath || 'No workspace'}
                disabled={projectDisabled || workspacePath.trim().length === 0}
                onClick={(event) => onOpenProjectMenu(event.currentTarget)}
              >
                <Folder size={13} strokeWidth={1.7} aria-hidden="true" />
                <span className="project-switcher-name">{projectName}</span>
                <ChevronsUpDown size={12} aria-hidden="true" />
              </button>
              <button
                type="button"
                className={`project-switcher composer-worktree-switcher${
                  worktreeActive ? ' is-worktree-active' : ''
                }`}
                ref={worktreeTriggerRef}
                aria-keyshortcuts={worktreeCommandsAvailable
                  ? [ariaShortcuts?.selectDraftWorkspace, ariaShortcuts?.chooseDraftBranch].filter(Boolean).join(' ') || undefined
                  : undefined}
                aria-haspopup="dialog"
                aria-expanded={worktreeMenuOpen}
                aria-controls={worktreeMenuOpen ? WORKTREE_MENU_ID : undefined}
                aria-label={`Worktrees. ${
                  worktreeActive ? `Current worktree: ${worktreeLabel}.` : 'Choose or create a worktree.'
                }`}
                title={worktreeTitle}
                disabled={worktreeDisabled || workspacePath.trim().length === 0}
                onClick={(event) => onOpenWorktreeMenu(event.currentTarget)}
              >
                <GitBranch size={13} strokeWidth={1.7} aria-hidden="true" />
                <span className="project-switcher-name">{worktreeLabel}</span>
                <ChevronsUpDown size={12} aria-hidden="true" />
              </button>
              <span
                className="composer-workspace-path mono"
                title={workspacePath || 'No workspace'}
              >
                {workspacePath || 'No workspace'}
              </span>
            </div>
          )}
          {goalIndicator}
          {busy && !showProjectRow && todoIndicator}
          {busy && !locked && busyHint && (
            <span className="composer-hint" title={busyHint}>
              {busyHint}
            </span>
          )}
          {busy && !locked && !cancelling && onBackgroundShells && (
            <BackgroundShellHint key={backgroundShellKey} launchedAt={backgroundShellLaunch}
              pending={backgroundShellPending} shortcut={backgroundShellShortcut} onMove={onBackgroundShells} />
          )}
          {(busy || locked) && (
            <span className="composer-status" role="status" aria-live="off">
              {busy ? (
                <>
                  <span className="pulse-dot" aria-hidden="true" />
                  <span title={statusText || 'Working…'}>{statusText || 'Working…'}</span>
                </>
              ) : (
                lockedStatus ?? 'Refreshing workspace state…'
              )}
            </span>
          )}
        </div>
      )}
    </div>
  );
}

/** Memoized: streaming transcript deltas leave every composer prop stable. */
export const Composer = memo(ComposerImpl);
Composer.displayName = 'Composer';
