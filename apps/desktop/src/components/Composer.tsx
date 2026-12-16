// Composer docked at the bottom of the workbench column: auto-growing textarea,
// Send / Queue / Steer / Stop buttons, keyboard conventions (Enter sends,
// Shift+Enter newline, Cmd/Ctrl+Enter sends, Alt+Enter queues first; while a
// turn is running the Follow-up behavior preference decides Enter — T55:
// Steer (default) injects the prompt into the running turn at the next step
// boundary; Queue (T23) parks it for auto-send after the turn; Alt+Enter always
// does the other one), opencode-style `/` command and `@` workspace-file
// popups, focus handling driven by `focusSignal`, and the composer-centric
// toolbar: the optional Build/Plan agent dropdown, the model trigger (opens
// the App-owned searchable model picker dialog) and the reasoning-variant
// dropdown live inside the card, while the footer shows only the current
// project switcher plus workspace path like OpenCode's `project ⌄ /path`.
// Prompt history (T18): ArrowUp on the first line recalls older sent prompts
// and ArrowDown on the last line walks forward again; multi-line caret
// movement is never hijacked. Keyboard hints live in the textarea tooltip/aria
// instead of persistent footer chatter; the footer's right side appears only
// while a turn is busy or the view is syncing. While busy it also carries a
// short `Enter steers · Alt+Enter queues` (or the Queue-preference equivalent)
// hint and a quiet Steer/Queue button next to Stop.
import {
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import type {
  ChangeEvent,
  ClipboardEvent as ReactClipboardEvent,
  DragEvent as ReactDragEvent,
  FormEvent,
  KeyboardEvent,
} from 'react';
import {
  ArrowUp,
  Check,
  ChevronDown,
  ChevronsUpDown,
  CornerDownRight,
  FileText,
  Folder,
  GitBranch,
  ListPlus,
  MessageSquare,
  Plus,
  Quote as QuoteIcon,
  Sparkles,
  Square,
  Terminal,
  X,
} from 'lucide-react';
import {
  pickImageFiles,
  pickWorkspaceFile,
  readImageAttachment,
  workspaceRelativePath,
  type AgentMode,
  type ComposerCommand,
  type ComposerSkill,
  type HomeSession,
  type ModelDto,
  type ReadImageAttachment,
  type ReasoningEffort,
  type ReasoningVariant,
} from '../contract';
import {
  IMAGE_ACCEPT,
  IMAGE_ERRORS,
  MAX_IMAGE_COUNT,
  clipboardImageFiles,
  droppedFiles,
  formatImageSize,
  imageOptimizationNote,
  imageOptimizationSummary,
  removePendingImage,
  resolveImageQueueAction,
  stageImageFiles,
  stageReadAttachmentFiles,
  transferHasFiles,
  uniqueErrors,
  type PendingImage,
  type StageResult,
} from '../lib/attachments';
import {
  COMPOSER_PLACEHOLDER,
  COMPOSER_QUEUE_PLACEHOLDER,
  COMPOSER_STEER_PLACEHOLDER,
  MAX_COMPOSER_ITEMS,
  MAX_SESSION_ITEMS,
  MAX_SKILL_ITEMS,
  MAX_SLASH_ITEMS,
  applyMention,
  buildMentionItems,
  detectComposerTrigger,
  filterCommands,
  groupMentionItems,
  isMentionableSkillId,
  mentionEmptyLabel,
  stepMentionIndex,
  type MentionGroup,
  type MentionItem,
} from '../lib/composer';
import { caretOnFirstLine, caretOnLastLine, type HistoryDirection } from '../lib/drafts';
import { describeError } from '../lib/format';
import { MAX_QUEUE_ITEMS, resolveComposerSubmitAction } from '../lib/followups';
import { homeSessionTitle } from '../lib/home';
import {
  isMentionableSessionId,
  sessionMentionMeta,
  sessionMentionTarget,
} from '../lib/sessionMentions';
import {
  COMPOSER_QUOTE_PLACEHOLDER,
  COMPOSER_QUOTE_QUEUE_PLACEHOLDER,
  COMPOSER_QUOTE_STEER_PLACEHOLDER,
  MAX_QUOTES,
  QUOTE_COPY,
  hasSendablePrompt,
  quoteSourceLabel,
  type MessageQuote,
} from '../lib/messageQuotes';
import type { FollowUpBehavior } from '../lib/preferences';
import { isTauri } from '../lib/tauri';
import { modelDisplayLabel, workspaceBasename, type ShortcutAria } from '../lib/view';
import { Dropdown } from './Dropdown';
import { PLUS_MENU_ID, PlusMenu, type PlusMenuAction } from './PlusMenu';
import { PROJECT_MENU_ID } from './ProjectMenu';
import { Spinner } from './ui';
import { WORKTREE_MENU_ID } from './WorktreeMenu';

const MIN_HEIGHT = 46;
const MAX_HEIGHT = 192;

/** Compact composer agent dropdown options (only when Show agent is ON). */
const AGENT_OPTIONS = [
  { value: 'build', label: 'Build', description: 'Write files and run tools' },
  { value: 'plan', label: 'Plan', description: 'Read-only planning — no edits or shell' },
] as const;

type PopupItem =
  | { kind: 'command'; command: ComposerCommand }
  | MentionItem;

function ComposerImpl({
  value,
  onChange,
  busy,
  cancelling,
  statusText,
  canSend,
  locked,
  lockedPlaceholder,
  lockedStatus,
  focusSignal,
  commands,
  files,
  skills,
  sessions,
  mode,
  modePending,
  onMode,
  modelId,
  models,
  modelBusy,
  modelPickerOpen,
  onOpenModelPicker,
  historyCount,
  historyCursor,
  historySignal,
  onHistoryNavigate,
  reasoningEffort,
  reasoningVariants,
  reasoningPending,
  onReasoningEffort,
  workspacePath,
  projectMenuOpen,
  projectDisabled,
  onOpenProjectMenu,
  worktreeLabel,
  worktreeTitle,
  worktreeActive,
  worktreeMenuOpen,
  worktreeDisabled,
  onOpenWorktreeMenu,
  onCommand,
  onMenuOpen,
  onAttachError,
  terminalOpen = false,
  onToggleTerminal,
  terminalShortcut = '',
  ariaShortcuts,
  onSend,
  onQueue,
  onSteer,
  followUpBehavior = 'steer',
  queuedCount,
  onCancel,
  showProjectRow = false,
  showAgent = true,
  spellcheck = true,
  hiddenModelIds = [],
  images,
  onImagesChange,
  quotes,
  onRemoveQuote,
  onClearQuotes,
  mcpPromptHint = null,
}: {
  value: string;
  onChange: (next: string) => void;
  busy: boolean;
  cancelling: boolean;
  statusText: string;
  canSend: boolean;
  locked: boolean;
  /**
   * T56: placeholder while the composer is locked (for example while another
   * session's turn is running in the background). Falls back to the normal
   * idle/busy placeholder.
   */
  lockedPlaceholder?: string;
  /** T56: status text shown in the footer while locked. */
  lockedStatus?: string;
  focusSignal: number;
  /** Active agent mode; `explore` (subagent) is read-only and shows no toggle. */
  mode: AgentMode;
  /** True while `switch_mode` is in flight. */
  modePending: boolean;
  onMode: (next: AgentMode) => void;
  modelId: string;
  models: readonly ModelDto[];
  /** True while `set_model` is rebuilding the runtime. */
  modelBusy: boolean;
  /** True while the App-owned searchable model picker dialog is open. */
  modelPickerOpen: boolean;
  /** Open the searchable model picker dialog (composer model button click). */
  onOpenModelPicker: () => void;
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
  /** True while switching/opening is unavailable. */
  worktreeDisabled: boolean;
  /** Open the worktree picker anchored to the worktree button. */
  onOpenWorktreeMenu: (anchor: HTMLElement) => void;
  /** Desktop command list (built-ins merged with custom `.opencode/commands`). */
  commands: readonly ComposerCommand[];
  /** Workspace-relative files offered for `@` context mentions. */
  files: readonly string[];
  /** Loaded agent skills offered for `@` mentions (T33); empty when none exist. */
  skills: readonly ComposerSkill[];
  /**
   * Recent top-level sessions across visible projects offered for `@` mentions
   * (T44; from the cross-workspace Home overview, filtered by App). The active
   * thread and archived/hidden/pending-delete threads are never passed.
   */
  sessions: readonly HomeSession[];
  onCommand: (command: ComposerCommand) => void;
  /** Called when a popup opens so the host can refresh workspace files and skills. */
  onMenuOpen?: () => void;
  /** Surface an attach failure (outside workspace, unreadable file) as a toast. */
  onAttachError: (message: string) => void;
  /** True while the integrated terminal panel is open (T28). */
  terminalOpen?: boolean;
  /** Toggle the integrated terminal panel (⌘J / Ctrl+J). */
  onToggleTerminal?: () => void;
  /** Platform shortcut hint for the terminal button tooltip (⌘J / Ctrl+J). */
  terminalShortcut?: string;
  /** T50: effective `aria-keyshortcuts` per editable action (unbound omitted). */
  ariaShortcuts?: ShortcutAria;
  onSend: () => void;
  /** Queue the current draft as a follow-up (busy Enter / Alt+Enter / Queue). */
  onQueue: () => void;
  /**
   * T55: steer the running turn with the current draft (busy Enter under the
   * default Steer preference, or Alt+Enter under the Queue preference).
   */
  onSteer: () => void;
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
  /** Show the compact Build/Plan agent dropdown (Preferences → Show agent). */
  showAgent?: boolean;
  /** Composer textarea spellcheck (Preferences → Spellcheck, default ON). */
  spellcheck?: boolean;
  /** Model ids hidden in Settings → Models; filtered from the dropdown only. */
  hiddenModelIds?: readonly string[];
  /** Staged image attachments for this session (in-memory only, T34). */
  images: readonly PendingImage[];
  /** Replace the staged image list (remove, picker, paste, drop, send-clear). */
  onImagesChange: (next: PendingImage[]) => void;
  /** T46: quote cards attached to this composer (in-memory, per session). */
  quotes: readonly MessageQuote[];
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
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const popupRef = useRef<HTMLDivElement>(null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const plusRef = useRef<HTMLButtonElement>(null);
  const [plusOpen, setPlusOpen] = useState(false);
  const [plusBusy, setPlusBusy] = useState<PlusMenuAction | null>(null);
  // T63: true while pasted/dropped/picked images are being read and
  // downscaled/re-encoded before they enter the staged strip.
  const [imageBusy, setImageBusy] = useState(false);
  const [dragActive, setDragActive] = useState(false);
  const dragDepthRef = useRef(0);
  const imageIdRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement>(null);
  // Latest staged images for async picker/reader callbacks (avoids stale
  // closures when the user stages while a read is in flight).
  const imagesRef = useRef(images);
  imagesRef.current = images;
  const [agentOpen, setAgentOpen] = useState(false);
  const agentRef = useRef<HTMLDivElement>(null);
  const agentTriggerRef = useRef<HTMLButtonElement>(null);
  const agentMenuId = useId();
  const listId = useId();
  const appliedSignal = useRef(-1);
  const pendingCaret = useRef<number | null>(null);
  const [caret, setCaret] = useState(value.length);
  const [dismissed, setDismissed] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);
  // Signature of the result set the highlight belongs to; when the query or
  // rows change the first row must be highlighted *during* that render, so a
  // fast Enter right after typing can never pick a stale row index.
  const [activeSignature, setActiveSignature] = useState<string | null>(null);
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
  const hasText = hasSendablePrompt(value, images.length);
  const hasQuotes = quotes.length > 0;
  const quoteWaitingForPrompt = hasQuotes && value.trim().length === 0;
  // T55: the busy Enter behavior follows the Follow-up behavior preference.
  const steerBehavior = followUpBehavior !== 'queue';
  const placeholder =
    locked && lockedPlaceholder !== undefined
      ? lockedPlaceholder
      : busy
        ? images.length > 0
          ? (steerBehavior ? IMAGE_ERRORS.steer : IMAGE_ERRORS.busy).replace(/\.$/, '…')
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

  // Close the compact agent menu on outside interaction; closing the pref
  // (Show agent OFF) also dismisses it so state never lingers.
  useEffect(() => {
    if (!agentOpen) return;
    const dismiss = (event: Event) => {
      if (event.target instanceof Node && agentRef.current?.contains(event.target)) return;
      setAgentOpen(false);
    };
    document.addEventListener('pointerdown', dismiss, true);
    return () => document.removeEventListener('pointerdown', dismiss, true);
  }, [agentOpen]);
  useEffect(() => {
    if (!showAgent) setAgentOpen(false);
  }, [showAgent]);

  // Opening the App-owned model picker (mod+k / mod+' / `/model` / palette /
  // composer button) owns the screen, so close the slash/@ popup and the "+"
  // and agent menus instead of stacking popovers behind the modal dialog.
  useEffect(() => {
    if (!modelPickerOpen) return;
    setDismissed(true);
    setPlusOpen(false);
    setAgentOpen(false);
  }, [modelPickerOpen]);

  const trigger = useMemo(() => {
    if (dismissed || locked) return null;
    return detectComposerTrigger(value, caret);
  }, [value, caret, dismissed, locked]);

  // Only mention-safe skill ids (no whitespace, no leading `@`) can be inserted
  // as one `@<id>` token; others stay available to the model via the prompt
  // listing + `skill` tool but are not offered as mention rows.
  const mentionSkills = useMemo(
    () => skills.filter((skill) => isMentionableSkillId(skill.id)),
    [skills],
  );
  // T44: only top-level sessions with a valid UUID can be one `@session:` token.
  // Archived/hidden/pending-delete/active filtering is done by App.
  const mentionSessions = useMemo(
    () =>
      sessions.filter(
        (session) => session.parent_id === null && isMentionableSessionId(session.id),
      ),
    [sessions],
  );

  const items = useMemo<PopupItem[]>(() => {
    if (trigger === null) return [];
    if (trigger.kind === 'slash') {
      return filterCommands(commands, trigger.query, MAX_SLASH_ITEMS).map((command) => ({
        kind: 'command' as const,
        command,
      }));
    }
    // `@` mentions: matching Skills first (T33), then Sessions (T44), then
    // workspace Files.
    return buildMentionItems(files, mentionSkills, mentionSessions, trigger.query, {
      skills: MAX_SKILL_ITEMS,
      sessions: MAX_SESSION_ITEMS,
      files: MAX_COMPOSER_ITEMS,
    });
  }, [trigger, commands, files, mentionSkills, mentionSessions]);

  // Sections are rendered whenever the popup can offer skills or sessions, so
  // the `@` popup reads "Skills" / "Sessions" / "Files"; a workspace with
  // neither keeps the original flat file list (and "Workspace files" label).
  const showMentionSections =
    trigger?.kind === 'mention' && (mentionSkills.length > 0 || mentionSessions.length > 0);
  const mentionGroups = useMemo<MentionGroup[]>(() => {
    if (trigger?.kind !== 'mention' || !showMentionSections) return [];
    return groupMentionItems(items.filter((item): item is MentionItem => item.kind !== 'command'));
  }, [trigger, showMentionSections, items]);

  const triggerKind = trigger?.kind ?? null;
  // Include row identities (not just the count) so an async sessions refresh
  // that swaps rows of the same length still resets the highlight to row 0.
  const itemSignature = `${triggerKind ?? ''}:${trigger?.query ?? ''}:${items
    .map((item) =>
      item.kind === 'command'
        ? `c:${item.command.name}`
        : item.kind === 'skill'
        ? `k:${item.skill.id}`
        : item.kind === 'session'
          ? `s:${item.session.id}`
          : `f:${item.path}`,
    )
    .join('|')}`;
  if (activeSignature !== itemSignature) {
    setActiveSignature(itemSignature);
    setActiveIndex(0);
  }
  // A mention query that matches nothing shows a non-selectable empty state
  // instead of silently vanishing; slash commands keep their old behavior.
  const mentionEmpty = trigger?.kind === 'mention' && items.length === 0;
  const popupOpen = trigger !== null && (items.length > 0 || mentionEmpty);
  const active = items.length === 0 ? 0 : Math.min(Math.max(activeIndex, 0), items.length - 1);

  useLayoutEffect(() => {
    if (!popupOpen) return;
    const place = () => {
      const wrap = wrapRef.current;
      const top = wrap?.getBoundingClientRect().top ?? window.innerHeight;
      // The popup is anchored inside the composer wrap, but the workbench
      // content viewport clips it (`overflow: hidden`). Keep the popup's top
      // below that viewport's top edge, otherwise the Skills/Files section
      // headers (or the first slash rows) get cut off on short windows such as
      // 940×640 — the popup must scroll internally instead of losing its top.
      const viewportTop =
        wrap?.closest('.content-viewport')?.getBoundingClientRect().top ?? 0;
      const available = Math.round(top - viewportTop - 14);
      setPopupMaxHeight(Math.max(160, Math.min(440, available)));
    };
    place();
    window.addEventListener('resize', place);
    return () => window.removeEventListener('resize', place);
  }, [popupOpen, items.length]);

  // The workspace file list is live: refresh it when a popup opens.
  useEffect(() => {
    if (triggerKind !== null) onMenuOpen?.();
  }, [triggerKind, onMenuOpen]);

  // Clicking anywhere outside the popup and the input dismisses it; typing
  // (a value change) reopens it.
  useEffect(() => {
    if (!popupOpen) return;
    const dismiss = (event: Event) => {
      const target = event.target;
      if (target instanceof Node) {
        if (popupRef.current?.contains(target) || textareaRef.current?.contains(target)) return;
      }
      setDismissed(true);
    };
    document.addEventListener('pointerdown', dismiss, true);
    return () => document.removeEventListener('pointerdown', dismiss, true);
  }, [popupOpen]);

  const resize = useCallback(() => {
    const textarea = textareaRef.current;
    if (!textarea) return;
    textarea.style.height = 'auto';
    const next = Math.min(Math.max(textarea.scrollHeight, MIN_HEIGHT), MAX_HEIGHT);
    textarea.style.height = `${next}px`;
    textarea.style.overflowY = textarea.scrollHeight > MAX_HEIGHT ? 'auto' : 'hidden';
  }, []);

  useLayoutEffect(() => {
    resize();
  }, [value, resize]);

  // Place the caret after an `@` file insertion once React has written the new
  // draft into the textarea.
  useLayoutEffect(() => {
    const textarea = textareaRef.current;
    if (!textarea || pendingCaret.current === null) return;
    const position = Math.min(pendingCaret.current, textarea.value.length);
    pendingCaret.current = null;
    textarea.focus();
    textarea.setSelectionRange(position, position);
    setCaret(position);
  }, [value]);

  useEffect(() => {
    const onResize = () => resize();
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [resize]);

  useEffect(() => {
    if (focusSignal === appliedSignal.current) return;
    appliedSignal.current = focusSignal;
    if (focusSignal > 0) {
      queueMicrotask(() => {
        const textarea = textareaRef.current;
        if (!textarea) return;
        // T43: the agent question dock owns focus while it is pending. A send's
        // optimistic focus bump is queued before the question event renders the
        // dock, so without this guard it would steal focus from the first option.
        if (document.querySelector('[data-question-dock]') !== null) return;
        textarea.focus();
        const end = textarea.value.length;
        textarea.setSelectionRange(end, end);
        setCaret(end);
        setDismissed(false);
        resize();
      });
    }
  }, [focusSignal, resize]);

  // After a prompt-history recall/restore, put the caret at the end of the
  // swapped draft and close any stale slash/@ popup. Typing resets the App's
  // history cursor without bumping this signal, so it never yanks the caret.
  const appliedHistorySignal = useRef(historySignal);
  useLayoutEffect(() => {
    if (historySignal === appliedHistorySignal.current) return;
    appliedHistorySignal.current = historySignal;
    const textarea = textareaRef.current;
    if (!textarea || textarea.disabled) return;
    textarea.focus();
    const end = textarea.value.length;
    textarea.setSelectionRange(end, end);
    setCaret(end);
    setDismissed(false);
    resize();
  }, [historySignal, resize]);

  function syncCaret() {
    const textarea = textareaRef.current;
    if (textarea && textarea.selectionStart !== null) {
      setCaret(textarea.selectionStart);
    }
  }

  function selectItem(index: number) {
    const item = items[index];
    if (!item || trigger === null) return;
    if (item.kind === 'command') {
      // App clears the slash text (or fills a template) and bumps focusSignal;
      // keep focus here too so the mouse path does not lose the caret.
      onCommand(item.command);
      queueMicrotask(() => {
        const textarea = textareaRef.current;
        if (textarea && !textarea.disabled) textarea.focus();
      });
      return;
    }
    // Skill rows insert the OpenCode-style `@<skill-id>` mention token; session
    // rows insert `@session:<uuid>` (T44, plain prompt text); file rows keep
    // inserting `@<path>` exactly as before.
    const token =
      item.kind === 'skill'
        ? item.skill.id
        : item.kind === 'session'
          ? (sessionMentionTarget(item.session.id) ?? item.session.id)
          : item.path;
    const inserted = applyMention(value, trigger, token);
    pendingCaret.current = inserted.caret;
    setDismissed(false);
    setCaret(inserted.caret);
    onChange(inserted.value);
    queueMicrotask(() => {
      const textarea = textareaRef.current;
      if (!textarea || textarea.disabled) return;
      textarea.focus();
      const position = Math.min(inserted.caret, textarea.value.length);
      textarea.setSelectionRange(position, position);
    });
  }

  // --- "+" menu (T6.2 / T34): Commands / Context / Attach file / image -----
  function applyInsert(start: number, end: number, inserted: string, base: string = value) {
    const next = base.slice(0, start) + inserted + base.slice(end);
    const caretPos = start + inserted.length;
    pendingCaret.current = caretPos;
    setDismissed(false);
    setCaret(caretPos);
    onChange(next);
    queueMicrotask(() => {
      const textarea = textareaRef.current;
      if (!textarea || textarea.disabled) return;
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
    if (action === 'attach-image') {
      void attachImage();
      return;
    }
    void attachFile();
  }

  async function attachFile() {
    if (plusBusy !== null) return;
    setPlusOpen(false);
    if (!isTauri()) {
      // Plain browser preview: no native picker; open the @ context menu instead.
      const { start, end, base } = caretSpan();
      applyInsert(start, end, `${spaceBefore(base, start)}@`, base);
      return;
    }
    setPlusBusy('attach');
    try {
      const picked = await pickWorkspaceFile();
      if (picked === null || picked.trim().length === 0) return; // cancelled: no-op
      const relative = await workspaceRelativePath(picked);
      const { start, end, base } = caretSpan();
      applyInsert(start, end, `${spaceBefore(base, start)}@${relative} `, base);
    } catch (reason) {
      onAttachError(`Could not attach the file: ${describeError(reason)}`);
    } finally {
      setPlusBusy(null);
    }
  }

  // --- T34: image staging (picker / paste / drop) ---------------------------
  function nextImageId(): string {
    imageIdRef.current += 1;
    return `img-${Date.now().toString(36)}-${imageIdRef.current}`;
  }

  function applyImageResult(result: StageResult): void {
    onImagesChange(result.images);
    for (const error of result.errors) {
      onAttachError(error);
    }
  }

  /** Read browser `File`s (drop, paste, browser-preview picker) and stage them. */
  async function addImageFiles(files: readonly File[]): Promise<void> {
    if (files.length === 0 || locked) return;
    setImageBusy(true);
    try {
      const result = await stageImageFiles(imagesRef.current, files, nextImageId);
      applyImageResult(result);
    } catch (reason) {
      onAttachError(`Could not attach the image: ${describeError(reason)}`);
    } finally {
      setImageBusy(false);
    }
  }

  /** Native multi-select picker → `read_image_attachment` per path → stage. */
  async function attachImage(): Promise<void> {
    if (plusBusy !== null) return;
    setPlusOpen(false);
    if (!isTauri()) {
      // Plain browser preview: use the hidden file input instead of the
      // native dialog (works in Chrome/Firefox/Safari without Tauri).
      fileInputRef.current?.click();
      return;
    }
    setPlusBusy('attach-image');
    setImageBusy(true);
    try {
      const paths = await pickImageFiles();
      if (paths.length === 0) return; // cancelled: no-op
      const read: ReadImageAttachment[] = [];
      const readErrors: string[] = [];
      for (const path of paths) {
        try {
          read.push(await readImageAttachment(path));
        } catch (reason) {
          readErrors.push(describeError(reason));
        }
      }
      if (read.length > 0) {
        // T63: downscale/re-encode large picker reads before staging so the
        // send payload, SQLite row and provider upload all shrink.
        const result = await stageReadAttachmentFiles(imagesRef.current, read, nextImageId);
        onImagesChange(result.images);
        for (const error of uniqueErrors([...readErrors, ...result.errors])) {
          onAttachError(error);
        }
      } else {
        for (const error of uniqueErrors(readErrors)) {
          onAttachError(error);
        }
      }
    } catch (reason) {
      onAttachError(`Could not attach the image: ${describeError(reason)}`);
    } finally {
      setImageBusy(false);
      setPlusBusy(null);
    }
  }

  function removeImage(id: string): void {
    if (locked) return;
    const next = removePendingImage(imagesRef.current, id);
    if (next !== imagesRef.current) onImagesChange(next);
  }

  function handleBrowserFilePick(event: ChangeEvent<HTMLInputElement>): void {
    const files = Array.from(event.currentTarget.files ?? []);
    event.currentTarget.value = '';
    void addImageFiles(files);
  }

  // Paste: only hijack the clipboard when it actually carries image files.
  // Plain-text paste keeps its native behavior; a clipboard with both text and
  // an image attaches the image (and suppresses the text paste).
  function handleComposerPaste(event: ReactClipboardEvent<HTMLFormElement>): void {
    if (locked) return;
    const files = clipboardImageFiles(event.clipboardData);
    if (files.length === 0) return;
    event.preventDefault();
    void addImageFiles(files);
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
    if (locked || !transferHasFiles(event.dataTransfer)) return;
    event.preventDefault();
    dragDepthRef.current = 0;
    setDragActive(false);
    void addImageFiles(droppedFiles(event.dataTransfer));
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
    if (restoreFocus) requestAnimationFrame(() => plusRef.current?.focus());
  }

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
    const next =
      current < 0
        ? delta > 0
          ? 0
          : options.length - 1
        : (current + delta + options.length) % options.length;
    options[next]?.focus();
  }

  function openAgentMenu(focus: 'first' | 'last' = 'first') {
    if (modePending || locked) return;
    setDismissed(true);
    setPlusOpen(false);
    setAgentOpen(true);
    requestAnimationFrame(() => focusAgentOption(focus === 'first' ? 1 : -1));
  }

  function chooseAgent(next: AgentMode) {
    setAgentOpen(false);
    if (next !== mode) onMode(next);
    requestAnimationFrame(() => agentTriggerRef.current?.focus());
  }

  function handleAgentTriggerKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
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
    } else if (event.key === 'Tab') {
      setAgentOpen(false);
    }
  }

  function handleKeydown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (popupOpen && (items.length > 0 || event.key === 'Escape')) {
      if (items.length === 0) {
        // Mention empty state: only Escape closes it; arrows/Enter fall
        // through so the typed text can still be sent as a normal prompt.
        event.preventDefault();
        event.stopPropagation();
        setDismissed(true);
        return;
      }
      if (event.key === 'ArrowDown') {
        event.preventDefault();
        setActiveIndex(stepMentionIndex(active, 1, items.length));
        return;
      }
      if (event.key === 'ArrowUp') {
        event.preventDefault();
        setActiveIndex(stepMentionIndex(active, -1, items.length));
        return;
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        setDismissed(true);
        return;
      }
      if (event.key === 'Tab' && !event.shiftKey) {
        event.preventDefault();
        selectItem(active);
        return;
      }
      if (event.key === 'Enter') {
        if (event.nativeEvent.isComposing || event.keyCode === 229) return;
        // Shift+Enter keeps its newline meaning while the menu is open; every
        // other Enter selects the highlighted row instead of sending the
        // slash/mention text as a prompt.
        if (event.shiftKey) return;
        event.preventDefault();
        selectItem(active);
        return;
      }
    }

    // Prompt history (T18): ArrowUp recalls older prompts only when the caret
    // is on the first line (an empty composer included); ArrowDown moves
    // forward only while browsing history and only from the last line. Inside
    // multi-line text every other Up/Down keeps normal caret movement.
    if (
      (event.key === 'ArrowUp' || event.key === 'ArrowDown') &&
      !event.shiftKey &&
      !event.altKey &&
      !event.metaKey &&
      !event.ctrlKey
    ) {
      const textarea = event.currentTarget;
      const start = textarea.selectionStart ?? textarea.value.length;
      const end = textarea.selectionEnd ?? textarea.value.length;
      if (start === end) {
        if (
          event.key === 'ArrowUp' &&
          historyCount > 0 &&
          caretOnFirstLine(textarea.value, start)
        ) {
          event.preventDefault();
          onHistoryNavigate('older');
          return;
        }
        if (
          event.key === 'ArrowDown' &&
          historyCursor !== null &&
          caretOnLastLine(textarea.value, start)
        ) {
          event.preventDefault();
          onHistoryNavigate('newer');
          return;
        }
      }
    }

    if (event.key !== 'Enter') return;
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    // T23 + T55 submit semantics (pure + tested in lib/followups):
    //  * Shift+Enter keeps its newline meaning (even while busy).
    //  * While busy, Enter / Cmd/Ctrl+Enter follow the Follow-up behavior
    //    preference: Steer (default) injects the draft into the running turn at
    //    the next step boundary; Queue parks it as a follow-up. Alt+Enter always
    //    does the other one, so both chords work under either preference.
    //  * Alt+Enter while idle queues first (App drains immediately); plain Enter
    //    / Cmd/Ctrl+Enter while idle still sends directly.
    const action = resolveComposerSubmitAction({
      key: event.key,
      shiftKey: event.shiftKey,
      altKey: event.altKey,
      metaOrCtrl: event.metaKey || event.ctrlKey,
      busy,
      locked,
      hasText,
      followUpBehavior,
    });
    if (action === 'newline' || action === 'ignore') return;
    if (action === 'steer') {
      event.preventDefault();
      // T55: steering is text-only in v1. Staged images are never silently
      // dropped: block the steer with a short toast; the images and the draft
      // stay in the composer until the turn finishes (Enter then sends them).
      if (images.length > 0) {
        onAttachError(IMAGE_ERRORS.steer);
        return;
      }
      onSteer();
      return;
    }
    if (action === 'queue') {
      event.preventDefault();
      // T23's queue is text-only. With images staged we never silently drop
      // them into a text queue: while a turn is running, Enter/Alt+Enter/Queue
      // are blocked with a short toast; Alt+Enter while idle sends directly
      // (the queue drains immediately anyway, so this is the same outcome
      // without losing the images).
      if (images.length > 0) {
        const mode = resolveImageQueueAction({ busy, locked, canSend });
        if (mode === 'block') {
          onAttachError(IMAGE_ERRORS.busy);
        } else if (mode === 'send') {
          onSend();
        }
        return;
      }
      onQueue();
      return;
    }
    // Direct send while idle stays guarded by the existing canSend checks
    // (syncing, pending permission, empty draft).
    if (busy || locked || !canSend) return;
    event.preventDefault();
    onSend();
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!busy && !locked && canSend) {
      onSend();
    }
  }

  function renderRow(item: PopupItem, index: number) {
    const selected = index === active;
    const optionId = `${listId}-option-${index}`;
    if (item.kind === 'command') {
      return (
        <div
          key={`command:${item.command.name}:${index}`}
          id={optionId}
          role="option"
          aria-selected={selected}
          className={`composer-popup-row${selected ? ' is-active' : ''}`}
          onMouseMove={() => setActiveIndex(index)}
          onClick={() => selectItem(index)}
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
    if (item.kind === 'skill') {
      return (
        <div
          key={`skill:${item.skill.id}:${index}`}
          id={optionId}
          role="option"
          aria-selected={selected}
          data-mention-kind="skill"
          data-skill-id={item.skill.id}
          data-skill-scope={item.skill.scope}
          className={`composer-popup-row composer-popup-skill${selected ? ' is-active' : ''}`}
          onMouseMove={() => setActiveIndex(index)}
          onClick={() => selectItem(index)}
          title={`${item.skill.name} · ${item.skill.scope === 'project' ? 'project' : 'global'} skill — inserts @${item.skill.id}`}
        >
          <Sparkles size={13} className="composer-popup-icon" aria-hidden="true" />
          <span className="composer-popup-name mono">@{item.skill.id}</span>
          <span className="composer-popup-badge">Skill</span>
          {item.skill.description && (
            <span className="composer-popup-description">{item.skill.description}</span>
          )}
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
          id={optionId}
          role="option"
          aria-selected={selected}
          data-mention-kind="session"
          data-session-id={item.session.id}
          className={`composer-popup-row composer-popup-session${selected ? ' is-active' : ''}`}
          onMouseMove={() => setActiveIndex(index)}
          onClick={() => selectItem(index)}
          title={`${title} — ${item.session.workspace_path} · inserts @${token}`}
        >
          <MessageSquare size={13} className="composer-popup-icon" aria-hidden="true" />
          <span className="composer-popup-session-title">{title}</span>
          <span className="composer-popup-session-meta">{meta}</span>
        </div>
      );
    }
    return (
      <div
        key={`file:${item.path}:${index}`}
        id={optionId}
        role="option"
        aria-selected={selected}
        data-mention-kind="file"
        className={`composer-popup-row composer-popup-file${selected ? ' is-active' : ''}`}
        onMouseMove={() => setActiveIndex(index)}
        onClick={() => selectItem(index)}
      >
        <FileText size={13} className="composer-popup-icon" aria-hidden="true" />
        <span className="composer-popup-path mono">{item.path}</span>
      </div>
    );
  }

  return (
    <div className="composer-wrap" ref={wrapRef}>
      {plusOpen && plusRef.current && (
        <PlusMenu
          anchor={plusRef.current}
          attaching={plusBusy}
          onSelect={selectPlusAction}
          onClose={(restoreFocus) => closePlus(restoreFocus)}
        />
      )}
      {popupOpen && (
        <div
          ref={popupRef}
          id={listId}
          className="composer-popup"
          style={{ maxHeight: popupMaxHeight }}
          role="listbox"
          aria-label={
            trigger?.kind === 'slash'
              ? 'Slash commands'
              : showMentionSections
                ? 'Mention skills, sessions and files'
                : 'Workspace files'
          }
          onMouseDown={(event) => event.preventDefault()}
        >
          {mentionEmpty ? (
            <div className="composer-popup-empty" role="presentation">
              {mentionEmptyLabel(mentionSkills, mentionSessions)}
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
                {group.items.map((item, offset) => renderRow(item, group.start + offset))}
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
        {dragActive && (
          <div className="composer-drop-hint" aria-hidden="true">
            Drop images to attach
          </div>
        )}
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
                    {quoteSourceLabel(quote.role, quote.detail)}
                  </span>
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
                <div
                  className="composer-quote-text"
                  title={quote.text}
                  data-testid="composer-quote-preview"
                >
                  {quote.text}
                </div>
              </div>
            ))}
          </div>
        )}
        {imageBusy && (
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
            <span>Optimizing image…</span>
          </div>
        )}
        {images.length > 0 && (
          <div
            className="composer-attachments"
            role="group"
            aria-label={`Attached images (${images.length} of ${MAX_IMAGE_COUNT})`}
            data-testid="composer-attachments"
          >
            {images.map((image) => (
              <div className="composer-attachment" key={image.id} data-testid="composer-attachment">
                <img
                  className="composer-attachment-thumb"
                  src={image.previewUrl}
                  alt={image.name}
                  draggable={false}
                />
                <span className="composer-attachment-meta">
                  <span className="composer-attachment-name" title={image.name}>
                    {image.name}
                  </span>
                  <span className="composer-attachment-size">{formatImageSize(image.size)}</span>
                  {image.optimization && (
                    <span
                      className="composer-attachment-note"
                      data-testid="composer-attachment-note"
                      title={imageOptimizationSummary(
                        image.optimization,
                        image.size,
                        image.media_type,
                      )}
                    >
                      {imageOptimizationNote(image.optimization, image.size)}
                    </span>
                  )}
                </span>
                <button
                  type="button"
                  className="composer-attachment-remove"
                  aria-label={`Remove ${image.name}`}
                  title="Remove image"
                  disabled={locked}
                  onClick={() => removeImage(image.id)}
                >
                  <X size={12} strokeWidth={2} aria-hidden="true" />
                </button>
              </div>
            ))}
            <span
              className="composer-attachments-count"
              aria-hidden="true"
              data-testid="composer-attachments-count"
            >
              {images.length}/{MAX_IMAGE_COUNT}
            </span>
          </div>
        )}
        <textarea
          ref={textareaRef}
          className="composer-input"
          rows={1}
          placeholder={placeholder}
          aria-label="Prompt"
          aria-autocomplete="list"
          aria-expanded={popupOpen}
          aria-controls={popupOpen ? listId : undefined}
          aria-activedescendant={
            popupOpen && items.length > 0 ? `${listId}-option-${active}` : undefined
          }
          aria-keyshortcuts="Enter Meta+Enter Control+Enter Alt+Enter"
          title={
            busy
              ? steerBehavior
                ? 'Enter steers · Alt+Enter queues · Shift+Enter newline'
                : 'Enter queues · Alt+Enter steers · Shift+Enter newline'
              : 'Enter sends · Shift+Enter newline'
          }
          spellCheck={spellcheck}
          value={value}
          onChange={(event) => {
            const textarea = event.currentTarget;
            setDismissed(false);
            setCaret(textarea.selectionStart ?? textarea.value.length);
            onChange(textarea.value);
          }}
          onKeyDown={handleKeydown}
          onSelect={syncCaret}
          onClick={syncCaret}
          disabled={locked}
        />
        {mcpPromptHint && (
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
              title="Add commands, context, a file or images"
              disabled={locked || plusBusy !== null}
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
            <button
              type="button"
              className={`icon-button composer-terminal${terminalOpen ? ' is-active' : ''}`}
              aria-label={terminalOpen ? 'Hide terminal' : 'Show terminal'}
              aria-pressed={terminalOpen}
              aria-keyshortcuts={ariaShortcuts?.toggleTerminal}
              title={terminalShortcut ? `Terminal · ${terminalShortcut}` : 'Terminal'}
              data-testid="composer-terminal-button"
              disabled={locked}
              onClick={onToggleTerminal}
            >
              <Terminal size={15} strokeWidth={1.8} aria-hidden="true" />
            </button>
            {showAgent && mode !== 'explore' ? (
              <div className="composer-agent" ref={agentRef}>
                <button
                  ref={agentTriggerRef}
                  type="button"
                  className="composer-agent-trigger"
                  aria-haspopup="menu"
                  aria-expanded={agentOpen}
                  aria-controls={agentOpen ? agentMenuId : undefined}
                  aria-label={`Agent mode: ${mode === 'plan' ? 'Plan' : 'Build'}`}
                  title="Agent mode — Build writes and runs tools; Plan is read-only"
                  disabled={modePending || locked}
                  onClick={() => {
                    if (agentOpen) closeAgent(false);
                    else openAgentMenu('first');
                  }}
                  onKeyDown={handleAgentTriggerKeyDown}
                >
                  <span>{mode === 'plan' ? 'Plan' : 'Build'}</span>
                  <ChevronDown size={12} aria-hidden="true" />
                </button>
                {agentOpen && (
                  <div
                    id={agentMenuId}
                    className="composer-agent-menu"
                    role="menu"
                    aria-label="Agent mode"
                    onKeyDown={handleAgentMenuKeyDown}
                  >
                    {AGENT_OPTIONS.map((option) => {
                      const selected = (mode === 'plan' ? 'plan' : 'build') === option.value;
                      return (
                        <button
                          key={option.value}
                          type="button"
                          role="menuitemradio"
                          aria-checked={selected}
                          className={`composer-agent-option${selected ? ' is-active' : ''}`}
                          disabled={modePending}
                          onClick={() => chooseAgent(option.value)}
                        >
                          <span className="composer-agent-option-top">
                            <span className="composer-agent-option-label">{option.label}</span>
                            {selected && <Check size={13} aria-hidden="true" />}
                          </span>
                          <span className="composer-agent-option-desc">{option.description}</span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            ) : mode === 'explore' ? (
              <span
                className="composer-readonly-note"
                title="Subagent sessions run read-only in Explore mode"
              >
                Read-only
              </span>
            ) : mode === 'plan' ? (
              <span
                className="composer-plan-indicator"
                title="Plan mode is active (read-only). Switch modes from the command palette or /build."
              >
                Plan
              </span>
            ) : null}
            <button
              type="button"
              className="button composer-model-trigger"
              aria-haspopup="dialog"
              aria-expanded={modelPickerOpen}
              aria-label={`Model: ${modelDisplayLabel(models, modelId)}`}
              aria-keyshortcuts={ariaShortcuts?.pickModel}
              title={modelId || 'No model selected'}
              data-testid="composer-model-button"
              disabled={modelBusy || locked || visibleModels.length === 0}
              onClick={onOpenModelPicker}
            >
              <span className="composer-model-label">{modelDisplayLabel(models, modelId)}</span>
              <ChevronDown size={14} aria-hidden="true" />
            </button>
            {reasoningVariants.length > 1 && (
              <Dropdown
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
                disabled={reasoningPending || modelBusy || locked || modelPickerOpen}
                title={
                  reasoningPending
                    ? 'Applying reasoning variant…'
                    : `Reasoning effort: ${reasoningEffort ?? 'default'} · ${modelId}`
                }
              />
            )}
          </div>
          <div className="composer-actions">
            {busy ? (
              <>
                {steerBehavior ? (
                  <button
                    type="button"
                    className="button composer-queue composer-steer"
                    onClick={onSteer}
                    disabled={locked || !hasText}
                    aria-label="Steer the running turn"
                    title={
                      images.length > 0
                        ? IMAGE_ERRORS.steer
                        : 'Steer the running turn · Enter · Alt+Enter queues'
                    }
                  >
                    <CornerDownRight size={14} strokeWidth={1.8} aria-hidden="true" />
                    <span>Steer</span>
                  </button>
                ) : (
                  <button
                    type="button"
                    className="button composer-queue"
                    onClick={onQueue}
                    disabled={locked || !hasText || queueFull}
                    aria-label={queueFull ? 'Queue full' : 'Queue follow-up'}
                    title={
                      queueFull
                        ? `Queue is full (${MAX_QUEUE_ITEMS})`
                        : images.length > 0
                          ? IMAGE_ERRORS.busy
                          : 'Queue follow-up · Enter · Alt+Enter steers'
                    }
                  >
                    <ListPlus size={14} strokeWidth={1.8} aria-hidden="true" />
                    <span>Queue</span>
                  </button>
                )}
                <button
                  type="button"
                  className="button button-danger-quiet composer-stop"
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
                disabled={!canSend || locked}
                aria-label="Send prompt"
                title="Send · Enter"
              >
                <ArrowUp size={16} strokeWidth={2.2} aria-hidden="true" />
              </button>
            )}
          </div>
        </div>
      </form>
      {(showProjectRow || busy || locked) && (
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
          {busy && !locked && (
            <span className="composer-hint">
              {steerBehavior ? 'Enter steers · Alt+Enter queues' : 'Enter queues · Alt+Enter steers'}
            </span>
          )}
          {(busy || locked) && (
            <span className="composer-status" role="status" aria-live="polite">
              {busy ? (
                <>
                  <span className="pulse-dot" aria-hidden="true" />
                  {statusText || 'Working…'}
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
