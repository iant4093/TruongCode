// T28 — integrated terminal panel: tabs + xterm.js instances backed by real
// PTYs in the Rust host (`terminal_open`/`terminal_write`/…).
//
// Each tab owns one xterm.js `Terminal` (its scrollback survives tab switches
// because the pane stays mounted, only hidden). Output arrives as base64 bytes
// over `tc://terminal-output` and is written to xterm as a `Uint8Array`, so
// ANSI/256/truecolor and UTF-8 are rendered exactly as the shell emitted them.
// Input flows xterm `onData` → `terminal_write`; `fit()` → `terminal_resize`.
//
// The panel stays mounted while the app is ready so shells keep running when
// the user visits Home/Search/Settings. Switching projects parks attached
// shells until a deliberate return verifies them. Closing the last visible
// tab closes the panel.
//
// Keyboard ownership: while focus is inside `.terminal-panel`, the app-level
// keymap is suspended (see `lib/terminal.ts` + `App.handleKeydown`) except
// ⌘J/Ctrl+J. Copy/paste chords are handled here explicitly (⌘C/⌘V on macOS;
// Ctrl+Shift+C/V elsewhere, plus Ctrl+C with a selection on Windows).
// The terminal's own right-click menu provides
// Copy / Quote / Paste / Select All / Clear / New terminal / Close terminal.
// T49: Quote captures verified, visible terminal output into
// the composer's shared quote cards (App `handleAddQuote`), clears the xterm
// selection, and hands focus to the composer; existing Copy/Paste/menu/keyboard
// ownership is unchanged.
// T96: the panel receives the terminal shell + font-size preferences. The
// chosen shell is used for new tabs only (open tabs keep their running shell;
// restarting an exited tab starts a fresh shell with the current preference).
// Font-size changes apply live to every mounted xterm (`options.fontSize` →
// `fit()` → xterm `onResize` → `terminal_resize`), preserving the scroll
// position of scrolled-up views where possible.
// T103: each xterm instance also owns a `SearchAddon` (search, highlight all
// matches, active-match decoration, scroll-to-match and match count). A
// compact in-panel search bar opens by default with ⌘F/Ctrl+F in the main
// buffer, or with Shift added in either buffer. The toolbar and right-click
// menu also offer Find in terminal. The bar runs a
// live search as you type, exposes Case sensitive / Regex / Whole word
// toggles, Enter/↓ next, Shift+Enter/↑ previous and Esc/X close (focus goes
// back to the terminal). Search only covers the active tab's xterm buffer and
// is re-targeted on tab switch; closing/hiding the panel closes the bar.
// T109: font family (curated installed-font stacks; `system` follows the
// existing app mono stack), line height (1.0–1.6), cursor style (bar default /
// block / underline) and cursor blink are preferences applied live to every
// mounted xterm (`options.fontFamily` / `lineHeight` / `cursorStyle` /
// `cursorBlink` → `fit()` → `onResize` → `terminal_resize`), preserving the
// scrolled-up anchor where possible. New tabs mount with the current
// appearance; no shell/PTY is restarted and the T96 font-size path is the same
// live reflow.
// T114: a curated terminal color palette (Follow app / Dark / Light / High
// contrast) is applied live to every mounted xterm `options.theme` (no PTY
// restart or reflow) and to the T103 search decorations; `auto` keeps
// following the app scheme + theme preset, explicit palettes stay pinned when
// the app scheme changes. New tabs mount with the current palette.

import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useImperativeHandle,
  type Ref,
  useRef,
  useState,
  type CSSProperties,
  type ChangeEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import { TerminalStatus } from './PanelStatus';
import { emitToast } from '../lib/toastBus';
import { OtherTerminalProjects, TerminalProjects } from './TerminalProjects';
import {
  otherTerminalProjects, parkedTerminalLimit, projectSelection, selectedTerminals,
  validTerminalCandidates, verifiedTerminalIds, type TerminalProject,
} from '../lib/terminalProjects';
import { TerminalPasteDialog, type PendingTerminalPaste } from './TerminalPasteDialog';
import { bracketedPaste, terminalPaste, TERMINAL_INPUT_LIMIT } from '../lib/terminalPaste';
import { terminalBell } from '../lib/terminalBell';
import { terminalTextInput } from '../lib/terminalTextInput';
import { TerminalTouchMenu } from '../lib/terminalTouchMenu';
import { TerminalTabs } from './TerminalTabs';
import { terminalPaneStep } from '../lib/terminalTabs';
import { blockedOverlay } from '../lib/shortcutSequence';
import { TerminalDivider, TerminalSplitButton, type TerminalSplitAction } from './TerminalSplit';
import {
  peerTerminal, selectTerminalSide, terminalSplitLayout, TERMINAL_DIVIDER,
  TERMINAL_SPLIT_MIN_WIDTH, type TerminalSplit,
} from '../lib/terminalSplit';
import { Terminal, type IViewportRange } from '@xterm/xterm';
import { terminalDirectories, type TerminalDirectories } from '../lib/terminalDirectories';
import {
  terminalFileProvider, terminalLinkGestures, terminalLinkRows, terminalMouseTracking,
  terminalEncodedWebCells, terminalWebCells, type TerminalLocation,
} from '../lib/terminalLinks';
import { publicTerminalAddress, terminalBrowserDestination, type TerminalWebLink } from '../lib/browserTerminalLink';
import { FitAddon } from '@xterm/addon-fit';
import { SearchAddon } from '@xterm/addon-search';
import { WebLinksAddon } from '@xterm/addon-web-links';
import {
  CaseSensitive,
  ChevronDown,
  Folders,
  ChevronUp,
  ClipboardPaste,
  Copy,
  Eraser,
  Plus,
  Quote as QuoteIcon,
  Regex,
  RotateCcw,
  Search,
  SquareTerminal,
  TextSelect,
  WholeWord,
  X,
} from 'lucide-react';

import {
  attachTerminal,
  type TerminalFileLink,
  closeAllTerminals,
  closeTerminal,
  listenTerminalExit,
  listenTerminalOutput,
  openTerminal,
  resizeTerminal,
  resumeTerminals,
  writeTerminal,
  type TerminalChat,
  type TerminalExitEvent,
  type TerminalInfo,
  type TerminalOutputEvent,
} from '../contract';
import { copyToClipboard, readClipboardText } from '../lib/clipboard';
import { isWindowsPlatform } from '../lib/tray';
import {
  selectionIntersectsTerminal, terminalSelection, windowsSelectionCopy, type TerminalSelection,
} from '../lib/terminalSelection';
import { TerminalSelectionKeys } from '../lib/terminalSelectionKeys';
import {
  ariaKeyshortcuts, chordFromEvent, eventMatchesChords, fixedShortcutLabel,
  matchesFixedFindNext, matchesFixedFindPrevious, type EffectiveKeymap,
} from '../lib/keymap';
import {
  promptBindingFree, promptShortcut, terminalPrompts, type TerminalPrompts,
} from '../lib/terminalPrompts';
import { terminalFocusBindings, type TerminalLeaderConfig } from '../lib/terminalLeader';
import { useTerminalLeader } from './TerminalLeader';
import { QUOTE_COPY, terminalQuoteDraft, type QuoteDraft } from '../lib/messageQuotes';
import { openExternalUrl } from '../lib/tauri';
import { currentResolvedScheme, currentThemePreset } from '../lib/themes';
import {
  DEFAULT_TERMINAL_PALETTE,
  normalizeTerminalPalette,
  terminalPaletteTheme,
  type TerminalPalettePreference,
} from '../lib/terminalPalette';
import {
  TERMINAL_FONT_SIZE_DEFAULT,
  clampTerminalFontSize,
  effectiveTerminalShell,
  normalizeTerminalShell,
  terminalLaunchChoice,
  type TerminalShellId,
  type WindowsPromptMarks,
} from '../lib/terminalSettings';
import {
  DEFAULT_TERMINAL_CURSOR_BLINK,
  DEFAULT_TERMINAL_CURSOR_STYLE,
  DEFAULT_TERMINAL_FONT_FAMILY,
  TERMINAL_LINE_HEIGHT_DEFAULT,
  mergeTerminalOptions,
  normalizeTerminalCursorBlink,
  normalizeTerminalCursorStyle,
  normalizeTerminalFontFamily,
  normalizeTerminalLineHeight,
  readTerminalSystemMono,
  resolveTerminalAppearance,
  terminalFontStack,
  type TerminalAppearancePreferences,
  type TerminalCursorStyle,
  type TerminalFontFamilyId,
} from '../lib/terminalAppearance';
import { useTerminalResize } from '../lib/terminalResize';
import { useTerminalShells } from '../lib/useTerminalShells';
import {
  TERMINAL_MAX_TABS,
  TERMINAL_SCROLLBACK,
  applyTerminalExit,
  applyTerminalFailure,
  applyTerminalInfo,
  createTerminalTab,
  decodeTerminalBase64,
  isTerminalCopyShortcut,
  isTerminalPasteShortcut,
  nextActiveKeyAfterClose,
  nextTerminalTabKey,
  terminalErrorMessage,
  terminalExitMessage,
  type TerminalTab,
} from '../lib/terminal';
import {
  EMPTY_TERMINAL_SEARCH_RESULT,
  TERMINAL_SEARCH_DEFAULT_FLAGS,
  TERMINAL_SEARCH_HIGHLIGHT_LIMIT,
  matchesTerminalFind,
  terminalFindBindings,
  terminalSearchDirectionForKey,
  terminalSearchOptions,
  terminalSearchShortcutLabel,
  terminalSearchStatus,
  terminalSelectionQuery,
  validateTerminalSearchQuery,
  type TerminalSearchFlags,
  type TerminalSearchResult,
} from '../lib/terminalSearch';

export interface TerminalPanelProps {
  /** Panel visible state owned by App (⌘J / composer button / palette). */
  open: boolean;
  /** True only on the workbench view (Home/Search/Settings hide the panel). */
  visible: boolean;
  /** A directly replaced standalone panel still tears down its old PTYs. */
  workspacePath: string;
  /** The workbench can park live shells, subject to native verification on return. */
  retainProjects?: boolean;
  /** Changes after an explicit successful reopen of the same workspace path. */
  projectVisit?: number;
  projectNames?: ReadonlyMap<string, string>;
  projectChanging?: boolean;
  /** Only new launches capture the displayed owner. Live shells remain unchanged. */
  chat?: TerminalChat | null;
  /** Revoke pending clipboard work during navigation or other decisions. */
  pasteBlocked?: boolean;
  /** Platform shortcut hint for tooltips (`⌘J` / `Ctrl+J`), '' when unbound. */
  shortcut: string;
  /**
   * Canonical chords for toggling the terminal and creating a terminal.
   * xterm must let these reach App's global keydown handler instead of typing
   * them into the shell; defaults to the historical Mod+J when omitted.
   */
  toggleChords?: readonly string[];
  /** Effective Find shortcuts and availability of shell prompt navigation. */
  keymap?: EffectiveKeymap;
  /** Only mounted panels with existing tabs handle extra tab requests. */
  newTabRef?: Ref<(workspace: string) => void>;
  /** Only the current, visible input participates in workbench region focus. */
  inputRef?: Ref<(workspace: string) => HTMLTextAreaElement | null>;
  onMoveRegion?: (event: KeyboardEvent) => boolean;
  newTabShortcut?: string;
  newTabAria?: string;
  /** Only provided for a configured, available workbench shortcut. */
  leader?: TerminalLeaderConfig;
  /** Hide the panel without closing its shells (X / Hide button). */
  onClosePanel: () => void;
  /** Keep a cold opening cancellable until its terminal events are attached. */
  onConnected?: () => void;
  /** T96: curated shell for new tabs (`default` = `$SHELL`). */
  terminalShell?: TerminalShellId;
  terminalPromptMarks?: WindowsPromptMarks;
  /** T96: xterm font size in px (11–20, default 13). */
  terminalFontSize?: number;
  /** T109: curated terminal font family id (`system` = current mono stack). */
  terminalFontFamily?: TerminalFontFamilyId;
  /** T109: xterm line-height multiplier (1.0–1.6, default 1.2). */
  terminalLineHeight?: number;
  /** T109: xterm cursor style (default `bar`). */
  terminalCursorStyle?: TerminalCursorStyle;
  /** T109: blink the xterm cursor (default true). */
  terminalCursorBlink?: boolean;
  /** Opt in to Windows Ctrl+V in addition to Ctrl+Shift+V. */
  terminalCtrlVPaste?: boolean;
  /** Opt out of Meta shortcuts for keyboard layout input on macOS. */
  terminalOptionMeta?: boolean;
  /** T114: curated terminal palette (`auto` follows the app scheme/preset). */
  terminalPalette?: TerminalPalettePreference;
  /**
   * T49: add the selected terminal output to the composer's quote cards (App's
   * shared `handleAddQuote`). The menu's Quote item is enabled only with a
   * selection. A false result keeps the selection for Copy or retry.
   */
  onQuote?: (draft: QuoteDraft) => boolean | void;
  onOpenFile?: (location: TerminalLocation, owner: TerminalFileLink, current: () => boolean) => void;
  onOpenWebLink?: (url: string, owner: TerminalWebLink) => void;
}

interface MatchAnchor {
  range: NonNullable<ReturnType<Terminal['getSelectionPosition']>>;
  buffer: Terminal['buffer']['active'];
  marker?: ReturnType<Terminal['registerMarker']>;
  reselected?: boolean;
}

function sameRange({ start, end }: MatchAnchor['range'], range: MatchAnchor['range'], row = start.y) {
  return row === range.start.y && start.x === range.start.x && end.x === range.end.x &&
    end.y - start.y === range.end.y - row;
}

function sameMatch(anchor: MatchAnchor, buffer: MatchAnchor['buffer'], range: MatchAnchor['range'], includeTrimmed = false) {
  // xterm pins a programmatic selection to row zero when its line is
  // trimmed. It still belongs to Find, but is no longer a valid hit.
  if (anchor.marker?.isDisposed && !includeTrimmed) return false;
  const row = anchor.marker?.isDisposed ? 0 : anchor.marker?.line;
  return anchor.buffer === buffer && sameRange(anchor.range, range, row);
}

function forgetMatch(runtime: TerminalRuntime) {
  runtime.match?.marker?.dispose();
  runtime.match = undefined;
}

function findOwnsSelection({ term, match, container }: TerminalRuntime) {
  // select() cancels xterm’s drag even before the pointer has moved.
  if (container.matches(':active')) return false;
  const range = term.getSelectionPosition?.();
  return !range || (!!match && !match.reselected && sameMatch(match, term.buffer.active, range, true));
}

// Derive the visible hit from xterm's cell grid. Its decoration DOM isn't
// painted until the next frame. Only deliberate Find actions move the bar.
function revealFindHit({ term }: TerminalRuntime, input: HTMLInputElement | null) {
  const bar = input?.closest<HTMLElement>('.terminal-search-query');
  if (!bar || !bar.parentElement?.dataset.compact) return;
  const panes = bar.closest('.terminal-panel')?.querySelector<HTMLElement>('.terminal-panes');
  if (!panes || panes.dataset.activeSide) return;
  const hit = term.getSelectionPosition?.();
  const screen = term.element?.querySelector('.xterm-screen')?.getBoundingClientRect();
  if (!hit || !screen?.width || !screen.height || !term.cols || !term.rows) return;
  const { viewportY } = term.buffer.active;
  const cell = screen.width / term.cols;
  const line = screen.height / term.rows;
  const bounds = bar.getBoundingClientRect();
  const overlaps = (x: number, y: number) => {
    const first = Math.max(hit.start.y, viewportY);
    const last = Math.min(hit.end.y, viewportY + term.rows - 1);
    for (let row = first; row <= last; row++) {
      const top = screen.top + (row - viewportY) * line;
      if (top >= y + bounds.height || top + line <= y) continue;
      const left = row === hit.start.y ? hit.start.x : 0;
      const right = row === hit.end.y ? hit.end.x : term.cols;
      if (left < right && screen.left + left * cell < x + bounds.width && screen.left + right * cell > x) return true;
    }
    return false;
  };
  if (!overlaps(bounds.left, bounds.top)) return;
  const area = panes.getBoundingClientRect();
  const opposite = area.left + area.right - bounds.right;
  // Prefer a horizontal move so consecutive hits in one column never
  // make the controls jump between the top and bottom of the screen.
  if (!overlaps(opposite, bounds.top)) bar.toggleAttribute('data-left');
  else if (!overlaps(bounds.left, area.top + area.bottom - bounds.bottom)) bar.toggleAttribute('data-bottom');
}

// xterm 0.16 also calls findPrevious on its own after output or a resize.
// It can do so after clearDecorations. Check before the addon selects or
// clears text, since onDidChangeResults arrives after the selection changed.
class TerminalSearchAddon extends SearchAddon {
  deferred = false;
  reportedHits = false;
  canRefresh: (query: string) => boolean = () => false;

  override findPrevious(...args: Parameters<SearchAddon['findPrevious']>) {
    return this.canRefresh(args[0]) && super.findPrevious(...args);
  }

  // A deliberate step may start from the reader's own selection.
  stepPrevious(term: Terminal, ...args: Parameters<SearchAddon['findPrevious']>) {
    const row = term.getSelectionPosition?.()?.start.y;
    this.reportedHits = false;
    if (super.findPrevious(...args)) return true;

    // xterm 0.16 can skip the wrap when the first hit is on the last
    // logical line. On that miss the addon cleared the selection but
    // reported hits synchronously. A fresh backward step starts at the end.
    if (row === undefined || !this.reportedHits || term.hasSelection()) return false;
    const buffer = term.buffer.active;
    const last = buffer.baseY + term.rows - 1;
    if (!Number.isSafeInteger(row) || row < 0 || row > last) return false;
    for (let y = last; y > row; y--) {
      if (!buffer.getLine(y)?.isWrapped) return false;
    }
    return super.findPrevious(...args);
  }
}

interface TerminalRuntime {
  term: Terminal;
  fit: FitAddon;
  /** T103: real xterm search addon attached to this terminal instance. */
  search: TerminalSearchAddon;
  /** `SearchAddon.onDidChangeResults` subscription (disposed with the terminal). */
  searchResults: { dispose(): void };
  /** A null anchor means the selected hit vanished. Wait for deliberate navigation. */
  match?: MatchAnchor | null;
  fileLinks?: { dispose(): void };
  linkGestures: ReturnType<typeof terminalLinkGestures>;
  linkRows: ReturnType<typeof terminalLinkRows>;
  prompts?: TerminalPrompts;
  bell?: ReturnType<typeof terminalBell>;
  directories?: TerminalDirectories;
  container: HTMLDivElement;
  /** Unsent input until the PTY is attached. Null rejects an oversized batch. */
  pendingInput: string | null;
  nativePasteFallback: boolean;
  textInput?: ReturnType<typeof terminalTextInput>;
  launch: number;
  selectionRevision: number;
  outputRevision: number;
}

function focusedTerminalInput(runtime: TerminalRuntime, target: EventTarget | null) {
  const area = runtime.term.textarea;
  return area && area === target && area.isConnected && runtime.container.contains(area) &&
    !area.disabled && !area.readOnly && !area.closest('[inert], [hidden]') &&
    !document.hidden && document.activeElement === area && document.hasFocus() ? area : null;
}

function reportsMouse(tab: TerminalTab, runtime: TerminalRuntime | undefined) {
  return tab.status === 'running' && terminalMouseTracking(runtime?.term);
}

function stopTerminalOutput(runtime: TerminalRuntime) {
  runtime.linkRows.reset();
  runtime.prompts?.stop();
  runtime.directories?.stop();
  runtime.bell?.dispose();
}

interface TerminalMenuState {
  x: number;
  y: number;
  key: number;
  selection: TerminalSelection | null;
  quoteTarget?: { add: NonNullable<TerminalPanelProps['onQuote']> };
  selectionBlocked: boolean;
  previousPrompt: boolean;
  nextPrompt: boolean;
}

type TerminalMenuAction =
  | 'copy'
  | 'quote'
  | 'paste'
  | 'select-all'
  | 'previous-prompt'
  | 'next-prompt'
  | 'find'
  | 'clear'
  | 'new'
  | 'close';

interface TerminalSearchUiState extends TerminalSearchFlags {
  open: boolean;
  query: string;
}

// The host accepts at most one MiB per write. A deferred launch buffers
// exactly one bounded input, so no prefix of a rejected paste can execute.
const MAX_START_INPUT = TERMINAL_INPUT_LIMIT;

const DEFAULT_SEARCH_UI_STATE: TerminalSearchUiState = {
  open: false,
  query: '',
  ...TERMINAL_SEARCH_DEFAULT_FLAGS,
};

type TerminalSearchDirection = 'start' | 'restart' | 'next' | 'previous';

function isMacPlatform(): boolean {
  if (typeof navigator === 'undefined') return false;
  return /Mac/i.test(`${navigator.platform ?? ''} ${navigator.userAgent ?? ''}`);
}

function pasteShortcutLabel(isMac: boolean): string {
  return isMac ? '⌘V' : 'Ctrl+Shift+V';
}

// xterm computes mouse cells from viewport coordinates and its own raw
// font metrics. Its host cancels the app frame's CSS zoom, so scale the
// resolved font instead. Stored appearance choices stay in logical pixels.
function terminalPixelFontSize(size: number): number {
  if (typeof document === 'undefined') return size;
  const zoom = Number(document.documentElement.style.getPropertyValue('--ui-zoom'));
  return zoom > 0 && Number.isFinite(zoom) ? Math.round(size * zoom * 100) / 100 : size;
}

/**
 * xterm options for a new runtime: fixed panel options + the current T96/T109
 * appearance (font family stack, size, line height, cursor style/blink) + the
 * T114 terminal palette theme. The live effects below mutate the same fields on
 * already mounted terminals.
 */
function terminalOptions(
  appearance: TerminalAppearancePreferences = {},
  palette: TerminalPalettePreference = DEFAULT_TERMINAL_PALETTE,
  macOptionIsMeta = true,
) {
  const options = mergeTerminalOptions(
    {
      // T103: `@xterm/addon-search@0.16` (the official SearchAddon for xterm 6)
      // needs xterm's proposed API for its selection position (`getSelectionPosition`)
      // and match decorations (`registerDecoration`) — both throw unless this is
      // enabled. Prompt integration also needs marker and decoration APIs.
      allowProposedApi: true,
      macOptionIsMeta,
      minimumContrastRatio: 1,
      rightClickSelectsWord: false,
      scrollback: TERMINAL_SCROLLBACK,
      theme: terminalPaletteTheme(
        palette,
        currentResolvedScheme(),
        currentThemePreset(),
      ),
    },
    appearance,
    readTerminalSystemMono(),
  );
  return { ...options, fontSize: terminalPixelFontSize(options.fontSize) };
}

interface TerminalPaletteSurface {
  background: string;
  foreground: string;
}

/**
 * T114: the canvas surface actually visible behind xterm. xterm's DOM renderer
 * paints ANSI/foreground colors but leaves the background transparent, so
 * `.terminal-panes` carries the theme background (and previously followed only
 * the app scheme/preset CSS). Resolve it from the same palette theme so an
 * explicit palette (e.g. High contrast on a Light app) really renders black.
 */
function currentPaletteSurface(palette: TerminalPalettePreference): TerminalPaletteSurface {
  const theme = terminalPaletteTheme(
    palette,
    currentResolvedScheme(),
    currentThemePreset(),
  );
  return {
    background: typeof theme.background === 'string' ? theme.background : '#0d0d0d',
    foreground: typeof theme.foreground === 'string' ? theme.foreground : '#e8e8e8',
  };
}

const DEFAULT_TOGGLE_CHORDS: readonly string[] = ['Mod+J'];

function TerminalPanelImpl({
  open,
  visible,
  workspacePath,
  retainProjects = false,
  projectVisit = 0,
  projectNames,
  projectChanging = false,
  chat = null,
  pasteBlocked = false,
  shortcut,
  toggleChords = DEFAULT_TOGGLE_CHORDS,
  keymap,
  newTabRef,
  inputRef,
  onMoveRegion,
  newTabShortcut,
  newTabAria,
  leader,
  onClosePanel,
  onConnected,
  onQuote,
  onOpenFile,
  onOpenWebLink,
  terminalShell = 'default',
  terminalPromptMarks,
  terminalFontSize = TERMINAL_FONT_SIZE_DEFAULT,
  terminalFontFamily = DEFAULT_TERMINAL_FONT_FAMILY,
  terminalLineHeight = TERMINAL_LINE_HEIGHT_DEFAULT,
  terminalCursorStyle = DEFAULT_TERMINAL_CURSOR_STYLE,
  terminalCursorBlink = DEFAULT_TERMINAL_CURSOR_BLINK,
  terminalCtrlVPaste = false,
  terminalOptionMeta = true,
  terminalPalette = DEFAULT_TERMINAL_PALETTE,
}: TerminalPanelProps) {
  const [listeners, setListeners] = useState<'pending' | 'failed' | 'ready'>('pending');
  const [listenerAttempt, setListenerAttempt] = useState(0);
  const [tabs, setTabs] = useState<TerminalTab[]>([]);
  type Group = TerminalProject<TerminalRuntime>;
  type ParkedEntry = Group['entries'][number] & { closeState?: 'closing' | 'unconfirmed' };
  type Parked = Omit<Group, 'entries'> & { entries: ParkedEntry[] };
  const [projects, setProjects] = useState(() => new Map<string, Parked>());
  const projectsRef = useRef(projects);
  const parked = useMemo(() => [...projects.values()].flatMap(project => project.entries.map(item => item.tab)), [projects]);
  const storeProject = useCallback((path: string, project: Parked | null) => {
    const next = new Map(projectsRef.current);
    if (project) next.set(path, project);
    else next.delete(path);
    projectsRef.current = next;
    setProjects(next);
  }, []);
  const [recovery, setRecovery] = useState<'idle' | 'checking' | 'closing' | 'ended' | 'limited'>('idle');
  const closingProjects = useRef(new Set<string>());
  const [closingOthers, setClosingOthers] = useState(false);
  const others = useMemo(() => otherTerminalProjects(projects, workspacePath, projectNames),
    [projects, workspacePath, projectNames]);
  type Review = { list: typeof others; owner: object; tabs: TerminalTab[]; active: number | null; anchor: HTMLElement };
  const [review, setReview] = useState<Review | null>(null);
  const reviewRef = useRef<Review | null>(null);
  const reviewFocus = useRef<HTMLElement | null>(null);
  const [retry, retryResume] = useState(0);
  const changing = useRef(projectChanging);
  const [ringing, setRinging] = useState<ReadonlySet<string>>(() => new Set());
  const [clearEnabled, setClearEnabled] = useState(false);
  const [, refreshFindHint] = useState(0);
  const [activeKey, setActiveKeyState] = useState<number | null>(null);
  const [split, setSplitState] = useState<TerminalSplit | null>(null);
  const [width, setWidth] = useState(0);
  const [ratio, setRatio] = useState(0.5);
  const layout = split && open && visible ? terminalSplitLayout(width, ratio) : null;
  const [menu, setMenuState] = useState<TerminalMenuState | null>(null);
  const [notice, setNoticeState] = useState<string | null>(null);
  // T103: in-panel search UI (per panel; the query/toggles are remembered while
  // the app is open, never persisted to disk).
  const [typedSearch, setSearchState] = useState<TerminalSearchUiState>(DEFAULT_SEARCH_UI_STATE);
  // A null result means a refresh would replace the reader's selection.
  const [searchResult, setSearchResult] = useState<TerminalSearchResult | null>(
    EMPTY_TERMINAL_SEARCH_RESULT,
  );
  const [searchError, setSearchError] = useState<string | null>(null);

  // T96: resolve availability-aware effective shell for new tabs + live font.
  const {
    shells: terminalShells,
    loading: shellListLoading,
    retry: retryShellList,
  } = useTerminalShells();
  const fontSize = clampTerminalFontSize(terminalFontSize);
  const fontFamily = normalizeTerminalFontFamily(terminalFontFamily);
  const lineHeight = normalizeTerminalLineHeight(terminalLineHeight);
  const cursorStyle = normalizeTerminalCursorStyle(terminalCursorStyle);
  const cursorBlink = normalizeTerminalCursorBlink(terminalCursorBlink);
  const palette = normalizeTerminalPalette(terminalPalette);
  const preferredShell = normalizeTerminalShell(terminalShell);
  const effectiveShell = effectiveTerminalShell(preferredShell, terminalShells);
  const launchChoice = terminalLaunchChoice(effectiveShell, isWindowsPlatform() ? terminalPromptMarks : undefined);
  const effectiveShellRef = useRef(launchChoice);
  effectiveShellRef.current = launchChoice;
  // T109: latest validated appearance (used by new runtimes in `mountRuntime`,
  // whose callback is stable and must not close over a stale render).
  const appearanceRef = useRef<TerminalAppearancePreferences>({});
  appearanceRef.current = {
    terminalFontFamily: fontFamily,
    terminalFontSize: fontSize,
    terminalLineHeight: lineHeight,
    terminalCursorStyle: cursorStyle,
    terminalCursorBlink: cursorBlink,
  };
  // T114: latest validated palette for new runtimes and bare callbacks.
  const paletteRef = useRef<TerminalPalettePreference>(palette);
  paletteRef.current = palette;
  // The xterm DOM renderer is transparent: `.terminal-panes` needs the palette
  // background too. Derived during render (so palette prop changes repaint the
  // surface immediately); a revision state bumps when an `auto` scheme/preset
  // switch changes the resolved surface.
  const paletteSurface = currentPaletteSurface(palette);
  const paletteSurfaceKey = `${paletteSurface.background}|${paletteSurface.foreground}`;
  const paletteSurfaceKeyRef = useRef<string>(paletteSurfaceKey);
  paletteSurfaceKeyRef.current = paletteSurfaceKey;
  const [, setPaletteSurfaceRevision] = useState(0);

  // Mutable mirrors so event handlers / async callbacks always see live state
  // without re-subscribing listeners on every React render.
  const tabsRef = useRef<TerminalTab[]>([]);
  const activeKeyRef = useRef<number | null>(null);
  const splitRef = useRef<TerminalSplit | null>(null);
  // Changing focus or shell invalidates an outstanding clipboard or file action.
  const actionRevision = useRef(0);
  const repeatInputs = useRef(new Map<string, WeakRef<Element>>());
  const paneKeyHeld = useRef('');
  const navigationHeld = useRef(new Map<string, {
    runtime: WeakRef<TerminalRuntime>; launch: number; owner: WeakRef<object>; revision: number;
  }>());
  // The PTY must not receive a held Ctrl+C once an async copy clears the
  // selection, even if the next keydown arrives on the other split pane.
  const copyHeld = useRef<string | null>(null);
  const shiftEnterHeld = useRef<string | null>(null);
  const killLineHeld = useRef(false);
  const rawF6 = useRef<{
    field: WeakRef<HTMLTextAreaElement>; owner: WeakRef<object>; launch: number; chord: string | null;
  } | null>(null);
  const [selectionKeys] = useState(() => new TerminalSelectionKeys());
  const [touch] = useState(() => new TerminalTouchMenu());
  const composing = useRef(false);
  const pasteBlockedRef = useRef(pasteBlocked);
  const pendingPaste = useRef<PendingTerminalPaste | null>(null);
  const [pasteReview, setPasteReview] = useState<PendingTerminalPaste | null>(null);
  useLayoutEffect(() => {
    pasteBlockedRef.current = pasteBlocked || !!review;
    if (pasteBlocked || review) actionRevision.current++;
  }, [pasteBlocked, review]);
  const openFileRef = useRef(onOpenFile);
  useLayoutEffect(() => { openFileRef.current = onOpenFile; }, [onOpenFile]);
  const openWebLinkRef = useRef(onOpenWebLink);
  useLayoutEffect(() => { openWebLinkRef.current = onOpenWebLink; }, [onOpenWebLink]);
  const paneInteraction = useRef(false);
  const openRef = useRef(open);
  const visibleRef = useRef(visible);
  const workspaceRef = useRef(workspacePath);
  const visitRef = useRef(projectVisit);
  const owner = useMemo(() => ({ workspace: workspacePath, chat, projectVisit }),
    [workspacePath, projectVisit, chat?.sessionId, chat?.createdAt, chat?.parentId]);
  const ownerRef = useRef(owner);
  const secondaryPress = useRef<{
    key: number; id: string | null; launch: number; owner: typeof owner;
    tracking: boolean; shift: boolean;
  } | null>(null);
  // Selected output is a separate, short-lived literal search. A typed
  // query and its flags can continue to follow deliberate tab switches.
  const [temporary, setTemporary] = useState<{
    source: {
      key: number; id: string; launch: number; owner: typeof owner; buffer: string;
      revision: number; range: MatchAnchor['range'];
    };
    query: string;
    caseSensitive: boolean;
    wholeWord: boolean;
  } | null>(null);
  const selection = temporary && open && visible && typedSearch.open &&
    temporary.source.owner === owner && temporary.source.key === activeKey &&
    tabs.some((tab) => tab.key === activeKey && tab.id === temporary.source.id && tab.status === 'running')
    ? temporary : null;
  const search = useMemo<TerminalSearchUiState>(() => selection ? {
    open: true, query: selection.query, regex: false,
    caseSensitive: selection.caseSensitive, wholeWord: selection.wholeWord,
  } : typedSearch, [selection, typedSearch]);
  const selectionSource = selection?.source;
  const selectionRef = useRef(selectionSource);
  selectionRef.current = selectionSource;
  // A pending browser gesture owns no clipboard text. Keep the original
  // textarea weakly so a delayed event cannot target a recycled tab or
  // keep an entire closed xterm alive.
  // Revoke an outstanding Ctrl+V on a settings round trip, even if it
  // ends with the original value. Never retain clipboard data here.
  const windowsPaste = useRef<object | null>(null);
  const pasteGesture = useRef<{
    ctrlV: object | null;
    field: WeakRef<HTMLTextAreaElement>;
    owner: typeof owner;
    id: string;
    launch: number;
    revision: number;
  } | null>(null);
  const requested = useRef(new Map<number, { owner: typeof owner; focusAfterFind?: boolean }>());
  useLayoutEffect(() => { ownerRef.current = owner; }, [owner]);
  const toggleChordsRef = useRef<readonly string[]>(toggleChords);
  toggleChordsRef.current = toggleChords;
  const map = keymap ?? leader?.keymap;
  const keymapRef = useRef(map);
  keymapRef.current = map;
  const ctrlVEnabled = terminalCtrlVPaste === true && isWindowsPlatform() &&
    !map?.byChord['Mod+V'] && !toggleChords.includes('Mod+V');
  useLayoutEffect(() => {
    windowsPaste.current = ctrlVEnabled ? {} : null;
  }, [ctrlVEnabled]);
  const regionKeys = useMemo(() => map && terminalFocusBindings(map), [map]);
  const regionRef = useRef({ keys: regionKeys, move: onMoveRegion });
  regionRef.current = { keys: regionKeys, move: onMoveRegion };
  const mac = isMacPlatform();
  const findKeys = useMemo(() => terminalFindBindings(mac, keymap ?? leader?.keymap), [mac, keymap, leader?.keymap]);
  const findKeysRef = useRef(findKeys);
  findKeysRef.current = findKeys;
  const findHeld = useRef<string | null>(null);
  const findPress = useCallback((event: KeyboardEvent, surface: 'normal' | 'alternate' | 'controls') => {
    const code = event.code || event.key.toLowerCase();
    if (event.repeat && code === findHeld.current) {
      return !event.isComposing && event.keyCode !== 229 && !event.getModifierState?.('AltGraph');
    }
    if (!event.repeat && code === findHeld.current) findHeld.current = null;
    if (!matchesTerminalFind(event, findKeysRef.current, surface)) return false;
    // Never change a held key from a search into shell input or vice versa,
    // including when an application changes buffers during key repeat.
    findHeld.current = code;
    return true;
  }, []);
  const mountedRef = useRef(true);
  const startingRef = useRef(new WeakSet<TerminalRuntime>());
  const suppressCreateRef = useRef(false);
  const menuValueRef = useRef<TerminalMenuState | null>(null);
  const noticeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const searchRef = useRef<TerminalSearchUiState>(DEFAULT_SEARCH_UI_STATE);
  searchRef.current = search;
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  // Give the temporary text its own browser undo history. When a search
  // continues on another owner only transfer focus if this field held it.
  const transferFocus = useRef(false);
  const bindSearchInput = useCallback((field: HTMLInputElement | null) => {
    if (!field) return;
    searchInputRef.current = field;
    if (transferFocus.current && document.activeElement === document.body && openRef.current && visibleRef.current) {
      field.focus({ preventScroll: true });
    }
    transferFocus.current = false;
    return () => {
      transferFocus.current = document.activeElement === field;
      searchInputRef.current = null;
    };
  }, []);
  const openSearchRef = useRef<() => void>(() => undefined);
  const runSearchRef = useRef<(direction: TerminalSearchDirection) => void>(() => undefined);
  // Last search inputs seen by the live-search effect, so it can tell a new
  // query (keep the current match when it still matches) from opening the bar,
  // a tab switch or an option toggle (restart from the top of the buffer).
  const previousSearchRef = useRef<
    TerminalSearchUiState & {
      activeKey: number | null;
      palette: TerminalPalettePreference;
      temporary: boolean;
    }
  >({
    ...DEFAULT_SEARCH_UI_STATE,
    activeKey: null,
    palette: DEFAULT_TERMINAL_PALETTE,
    temporary: false,
  });

  const runtimesRef = useRef<Map<number, TerminalRuntime>>(new Map());
  // Key translation is independent of cell geometry. Update even hidden tabs
  // in place without fitting the terminal or resizing the shell.
  const optionMeta = !mac || terminalOptionMeta !== false;
  const optionMetaRef = useRef(optionMeta);
  useLayoutEffect(() => {
    optionMetaRef.current = optionMeta;
    for (const { term } of runtimesRef.current.values()) term.options.macOptionIsMeta = optionMeta;
  }, [optionMeta]);
  const containersRef = useRef<Map<number, HTMLDivElement>>(new Map());
  const panesRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const clearButton = useRef<HTMLButtonElement>(null);

  openRef.current = open;
  visibleRef.current = visible;
  changing.current = projectChanging;

  // --- stable state helpers ------------------------------------------------

  const updateTabs = useCallback((updater: (current: TerminalTab[]) => TerminalTab[]) => {
    const next = updater(tabsRef.current);
    tabsRef.current = next;
    setTabs(next);
  }, []);

  const setSplit = useCallback((next: TerminalSplit | null) => {
    splitRef.current = next;
    setSplitState(next);
  }, []);

  const setActiveKey = useCallback((key: number | null, inPane = false) => {
    const previous = activeKeyRef.current;
    if (previous === key) return;
    if (previous !== null) runtimesRef.current.get(previous)?.linkGestures.revoke();
    actionRevision.current++;
    setTemporary(null);
    paneInteraction.current = inPane;
    setSplit(selectTerminalSide(splitRef.current, previous, key));
    activeKeyRef.current = key;
    setActiveKeyState(key);
  }, [setSplit]);

  const setMenu = useCallback((next: TerminalMenuState | null) => {
    menuValueRef.current = next;
    setMenuState(next);
  }, []);

  useLayoutEffect(() => {
    if (!open || !visible || pasteBlocked) return;
    const start = () => { composing.current = true; };
    const end = () => { composing.current = false; };
    window.addEventListener('compositionstart', start, true);
    window.addEventListener('compositionend', end, true);
    window.addEventListener('blur', end, true);
    return () => {
      end();
      window.removeEventListener('compositionstart', start, true);
      window.removeEventListener('compositionend', end, true);
      window.removeEventListener('blur', end, true);
    };
  }, [open, visible, pasteBlocked]);
  useLayoutEffect(() => touch.cancel, [touch, open, visible, activeKey, split, owner, pasteBlocked]);
  useLayoutEffect(() => {
    setMenu(null);
  }, [owner, pasteBlocked, setMenu]);

  const setNotice = useCallback((text: string | null) => {
    setNoticeState(text);
    if (noticeTimerRef.current !== null) {
      clearTimeout(noticeTimerRef.current);
      noticeTimerRef.current = null;
    }
    if (text !== null) {
      noticeTimerRef.current = setTimeout(() => {
        noticeTimerRef.current = null;
        setNoticeState(null);
      }, 5000);
    }
  }, []);

  const fitRuntime = useCallback((key: number) => {
    const runtime = runtimesRef.current.get(key);
    if (!runtime) return;
    const element = runtime.container;
    if (!element.isConnected || element.clientWidth < 2 || element.clientHeight < 2) return;
    try {
      runtime.fit.fit();
    } catch {
      // A hidden/zero-size pane cannot be measured; the next resize fits it.
    }
  }, []);

  const focusRuntime = useCallback((key: number) => {
    if (changing.current || !openRef.current || !visibleRef.current || activeKeyRef.current !== key) return;
    const runtime = runtimesRef.current.get(key);
    if (!runtime) return;
    try {
      runtime.term.focus();
    } catch {
      // Focus can fail transiently while a pane is being hidden.
    }
  }, []);

  const captureSelection = useCallback((key: number, runtime: TerminalRuntime): TerminalSelection | null => {
    const selection = terminalSelection(runtime.term);
    const tab = tabsRef.current.find((row) => row.key === key);
    if (!selection || !tab) return null;
    const { launch, selectionRevision } = runtime;
    const owner = ownerRef.current;
    const current = () => !document.hidden && openRef.current && visibleRef.current && !pendingPaste.current &&
      !pasteBlockedRef.current && activeKeyRef.current === key && owner === ownerRef.current &&
      runtimesRef.current.get(key) === runtime && runtime.launch === launch &&
      runtime.selectionRevision === selectionRevision && runtime.container.isConnected &&
      !runtime.container.closest('[inert], [hidden], [aria-hidden="true"]') &&
      tabsRef.current.some((row) => row.key === key && row.id === tab.id && row.status === tab.status) &&
      selection.current();
    return current() ? { current, read: () => current() ? selection.read() : null } : null;
  }, []);

  const copySelection = useCallback((key: number, selection: TerminalSelection | null, clear: boolean) => {
    const runtime = runtimesRef.current.get(key);
    const text = selection?.read();
    if (!selection || !text || !runtime) {
      setNotice('Cannot copy hidden or changed terminal text. Select visible text again.');
      return;
    }
    const field = runtime.term.textarea;
    const revision = ++actionRevision.current;
    let fallbackFocused = false;
    const current = (fallback?: HTMLTextAreaElement) => {
      // The shared helper can move focus once into its temporary textarea.
      // Keep the existing blur guard for all other focus changes.
      if (fallback && field) {
        if (selection.read() !== text || fallback.value !== text.replace(/\r\n?/g, '\n') || fallback.selectionStart !== 0 ||
            fallback.selectionEnd !== fallback.value.length || fallback !== document.activeElement) return false;
        fallbackFocused = true;
      }
      return actionRevision.current === revision + Number(fallbackFocused) && selection.current() &&
        !menuValueRef.current && (!field || (field.isConnected && document.hasFocus() &&
          runtime.container.contains(field) && document.activeElement === (fallback ?? field)));
    };
    if (!current()) return;
    void copyToClipboard(text, current, field).then((copied) => {
      if (!current()) return;
      if (!copied) setNotice('Could not copy the terminal selection.');
      else if (clear && selection.read() === text) runtime.term.clearSelection();
    });
  }, [setNotice]);

  useLayoutEffect(() => {
    // Native Edit > Copy does not necessarily dispatch a keydown. Intercept
    // both xterm's own copy listener and DOM selections crossing its renderer.
    const transfer = (event: ClipboardEvent) => {
      for (const [key, runtime] of runtimesRef.current) {
        if (!selectionIntersectsTerminal(runtime.container, event.target)) continue;
        const allowed = !event.defaultPrevented && event.type === 'copy' && !menuValueRef.current &&
          focusedTerminalInput(runtime, event.target);
        event.preventDefault();
        event.stopImmediatePropagation();
        if (!allowed) return;
        const text = captureSelection(key, runtime)?.read();
        if (!text) {
          if (runtime.term.hasSelection()) setNotice('Select visible terminal text to copy.');
          return;
        }
        try {
          if (!event.clipboardData) throw new Error();
          event.clipboardData.setData('text/plain', text);
        } catch {
          setNotice('Could not copy the terminal selection.');
        }
        return;
      }
    };
    document.addEventListener('copy', transfer, true);
    document.addEventListener('cut', transfer, true);
    return () => {
      document.removeEventListener('copy', transfer, true);
      document.removeEventListener('cut', transfer, true);
    };
  }, [captureSelection, setNotice]);

  const fitActive = useCallback(() => {
    if (!openRef.current || !visibleRef.current) return;
    const key = activeKeyRef.current;
    if (key === null) return;
    fitRuntime(key);
    const peer = peerTerminal(splitRef.current, key);
    if (peer !== null && !runtimesRef.current.get(peer)?.container.closest('[aria-hidden="true"]')) {
      fitRuntime(peer);
    }
  }, [fitRuntime]);

  // --- T103: in-panel search (xterm SearchAddon) ---------------------------

  const observeResults = useCallback((key: number, runtime: TerminalRuntime) => {
    const { search, term } = runtime;
    search.canRefresh = query => {
      const state = searchRef.current;
      if (search.deferred || !query || !state.open || state.query !== query || !openRef.current ||
          !visibleRef.current || activeKeyRef.current !== key || runtimesRef.current.get(key)?.search !== search) return false;
      if (findOwnsSelection(runtime)) return true;
      // Stop passive scans and announce the pause once. Only an explicit
      // step or fresh search should take the selection back.
      search.deferred = true;
      setSearchResult(null);
      return false;
    };
    return search.onDidChangeResults(event => {
      if (activeKeyRef.current !== key || runtimesRef.current.get(key)?.search !== search || !searchRef.current.open) return;
      search.deferred = false;
      search.reportedHits = event.resultCount > 0;
      const range = term.getSelectionPosition?.();
      const buffer = term.buffer.active;
      // A background refresh can select a different hit when output has
      // replaced or scrolled the old one out of history. Only a user step
      // may move the selection. A single marker follows a surviving line.
      if (runtime.match !== undefined && (!runtime.match || !range || !sameMatch(runtime.match, buffer, range))) {
        forgetMatch(runtime);
        runtime.match = null;
        if (range) {
          search.clearActiveDecoration();
          term.clearSelection();
        }
        setSearchResult({ resultIndex: -1, resultCount: event.resultCount });
        return;
      }
      if (range && !runtime.match) {
        const marker = buffer.type === 'normal'
          ? term.registerMarker?.(range.start.y - buffer.baseY - buffer.cursorY) : undefined;
        runtime.match = { range, buffer, marker };
      } else if (runtime.match) {
        runtime.match.reselected = false;
      }
      setSearchResult({ resultIndex: event.resultIndex, resultCount: event.resultCount });
    });
  }, []);

  const clearRuntimeSearch = useCallback((runtime: TerminalRuntime, clearSelection = true) => {
    forgetMatch(runtime);
    try {
      runtime.search.clearDecorations();
    } catch {
      // The addon/terminal may already be disposed while a tab closes.
    }
    if (clearSelection) {
      try {
        runtime.term.clearSelection();
      } catch {
        // Same as above.
      }
    }
  }, []);

  const runTerminalSearch = useCallback(
    (direction: TerminalSearchDirection | 'refresh' | 'selection') => {
      const state = searchRef.current;
      const key = activeKeyRef.current;
      const runtime = key === null ? undefined : runtimesRef.current.get(key);
      if (!state.open || runtime === undefined) return;
      const source = selectionRef.current;
      if (source && (source.key !== key || source.owner !== ownerRef.current ||
          source.launch !== runtime.launch || source.buffer !== runtime.term.buffer.active.type ||
          !openRef.current || !visibleRef.current ||
          !tabsRef.current.some((tab) => tab.key === key && tab.id === source.id && tab.status === 'running'))) return;
      const query = state.query;
      const error = validateTerminalSearchQuery(query, state.regex);
      if (error !== null) {
        clearRuntimeSearch(runtime);
        setSearchResult(EMPTY_TERMINAL_SEARCH_RESULT);
        setSearchError(error);
        return;
      }
      if (query.length === 0) {
        clearRuntimeSearch(runtime);
        setSearchResult(EMPTY_TERMINAL_SEARCH_RESULT);
        setSearchError(null);
        return;
      }
      try {
        if (direction !== 'refresh') forgetMatch(runtime);
        if (direction === 'restart' || direction === 'selection') {
          // Clearing the cached query makes xterm search from the START of
          // an existing selection. Only seed the first lookup from the exact
          // visible range that opened Find. A redraw can even reuse a row.
          const range = direction === 'selection' && runtime.term.getSelectionPosition?.();
          const keep = range && source && runtime.selectionRevision === source.revision &&
            sameRange(source.range, range) && terminalSelectionQuery(runtime.term) === query;
          clearRuntimeSearch(runtime, !keep);
        }
        // T114: highlight decorations follow the palette actually rendered —
        // `auto` resolves to the current app scheme; explicit Dark/Light/High
        // contrast palettes use their own curated decorations.
        const options = terminalSearchOptions(
          state,
          currentResolvedScheme(),
          paletteRef.current,
        );
        if (direction === 'refresh') {
          const { term, search } = runtime;
          const buffer = term.buffer.active;
          const top = buffer.viewportY;
          try {
            // Invalidate cached highlights and extend the current hit, as on
            // a normal quiet-buffer refresh. Do not advance the selection.
            search.clearDecorations();
            search.findPrevious(query, { ...options, incremental: true });
          } finally {
            if (term.buffer.active === buffer && buffer.viewportY !== top) term.scrollToLine(top);
          }
        } else if (direction === 'previous') runtime.search.stepPrevious(runtime.term, query, options);
        else runtime.search.findNext(query, options);
        if (direction !== 'refresh') revealFindHit(runtime, searchInputRef.current);
        setSearchError(null);
      } catch {
        // A pattern/column the engine rejects or a disposed buffer must never
        // crash the panel: clear highlights and report an honest error.
        clearRuntimeSearch(runtime);
        setSearchResult(EMPTY_TERMINAL_SEARCH_RESULT);
        setSearchError('Search failed');
      }
    },
    [clearRuntimeSearch],
  );

  const openSearch = useCallback(() => {
    setMenu(null);
    const current = searchRef.current;
    if (current.open) {
      // Already open (⌘F again / menu item): focus and select the query.
      const input = searchInputRef.current;
      if (input !== null) {
        input.focus();
        input.select();
      }
      return;
    }
    const key = activeKeyRef.current;
    const tab = tabsRef.current.find((candidate) => candidate.key === key);
    const runtime = key === null ? undefined : runtimesRef.current.get(key);
    if (key !== null && runtime && tab?.id && tab.status === 'running' && openRef.current &&
        visibleRef.current && !document.hidden && runtime.container.isConnected &&
        runtime.container.clientWidth && runtime.container.clientHeight &&
        !runtime.container.closest('[hidden], [inert], [aria-hidden="true"]') && runtime.term.hasSelection()) {
      const revision = runtime.selectionRevision;
      const query = terminalSelectionQuery(runtime.term);
      const range = query && runtime.term.getSelectionPosition();
      if (query && range) setTemporary({
        source: { key, id: tab.id, launch: runtime.launch, owner: ownerRef.current,
          buffer: runtime.term.buffer.active.type, revision, range },
        query, caseSensitive: current.caseSensitive, wholeWord: false,
      });
    }
    setSearchState((previous) => (previous.open ? previous : { ...previous, open: true }));
  }, [setMenu]);

  const closeSearch = useCallback(
    (restoreFocus = true) => {
      const key = activeKeyRef.current;
      const runtime = key === null ? undefined : runtimesRef.current.get(key);
      if (runtime) clearRuntimeSearch(runtime, findOwnsSelection(runtime));
      setTemporary(null);
      setSearchState((current) => (current.open ? { ...current, open: false } : current));
      setSearchResult(EMPTY_TERMINAL_SEARCH_RESULT);
      setSearchError(null);
      if (restoreFocus && key !== null) focusRuntime(key);
    },
    [clearRuntimeSearch, focusRuntime],
  );

  useLayoutEffect(() => {
    if (!temporary?.source) return;
    if (!selectionSource) {
      setTemporary(null);
      return;
    }
    const runtime = runtimesRef.current.get(selectionSource.key);
    if (!runtime) return;
    const changes = runtime.term.buffer.onBufferChange(() => {
      if (selectionRef.current !== selectionSource) return;
      clearRuntimeSearch(runtime, false);
      setTemporary(null);
    });
    return () => changes.dispose();
  }, [temporary?.source, selectionSource, clearRuntimeSearch]);

  // Mutable mirrors so the xterm key handler / async mount callback always call
  // the latest callbacks without re-creating runtimes on every render.
  openSearchRef.current = openSearch;
  runSearchRef.current = runTerminalSearch;

  // --- terminal data / resize / exit --------------------------------------

  const handleTerminalData = useCallback((key: number, data: string) => {
    if (changing.current || reviewRef.current || !openRef.current || !visibleRef.current) return;
    const tab = tabsRef.current.find((candidate) => candidate.key === key);
    if (tab === undefined) return;
    if (tab.status === 'exited' || tab.status === 'error') return;
    if (pendingPaste.current?.key === key) return;
    if (activeKeyRef.current === key) actionRevision.current++;
    if (tab.id === null || tab.status === 'starting') {
      const runtime = runtimesRef.current.get(key);
      if (runtime && runtime.pendingInput !== null) {
        runtime.pendingInput = runtime.pendingInput.length + data.length > MAX_START_INPUT
          ? null : runtime.pendingInput + data;
      }
      return;
    }
    void writeTerminal(tab.id, data).catch(() => undefined);
  }, []);

  const answerPaste = useCallback((request: PendingTerminalPaste, send: boolean) => {
    if (pendingPaste.current !== request) return;
    pendingPaste.current = null;
    setPasteReview(null);
    if (!request.current()) return;
    const term = runtimesRef.current.get(request.key)?.term;
    if (term && send) {
      if (bracketedPaste(term) !== request.review.bracketed) {
        setNotice('The terminal paste mode changed. Paste again to review the new behavior.');
      } else {
        term.paste(request.review.text);
      }
    }
    focusRuntime(request.key);
  }, [focusRuntime, setNotice]);

  // Switching panes, changing projects and a PTY exit all revoke a pending
  // approval. The identity is checked synchronously again on activation.
  useLayoutEffect(() => {
    if (pasteReview && !pasteReview.current()) answerPaste(pasteReview, false);
  });
  useEffect(() => {
    const abandon = () => {
      actionRevision.current++;
      if (pendingPaste.current) answerPaste(pendingPaste.current, false);
    };
    const hidden = () => { if (document.hidden) abandon(); };
    window.addEventListener('blur', abandon);
    document.addEventListener('visibilitychange', hidden);
    return () => {
      window.removeEventListener('blur', abandon);
      document.removeEventListener('visibilitychange', hidden);
    };
  }, [answerPaste]);

  const pasteFromClipboard = useCallback(
    async (key: number, nativeText?: string, ctrlV?: object | null) => {
      const runtime = runtimesRef.current.get(key);
      if (!runtime || activeKeyRef.current !== key || pendingPaste.current || !openRef.current ||
          !visibleRef.current || pasteBlockedRef.current) return;
      const tab = tabsRef.current.find((candidate) => candidate.key === key);
      if (!tab?.id || tab.status !== 'running') {
        setNotice('Wait for a running terminal before pasting.');
        return;
      }
      const launch = runtime.launch;
      const owner = ownerRef.current;
      focusRuntime(key);
      runtime.nativePasteFallback = false;
      const revision = ++actionRevision.current;
      const current = () => revision === actionRevision.current && runtimesRef.current.get(key) === runtime &&
        (!ctrlV || ctrlV === windowsPaste.current) &&
        !pasteBlockedRef.current && owner === ownerRef.current && runtime.launch === launch &&
        openRef.current && visibleRef.current && activeKeyRef.current === key &&
        tabsRef.current.some((row) => row.key === key && row.id === tab.id && row.status === 'running');
      let text = nativeText;
      if (text === undefined) {
        // A denied native menu read may fall back to the WebView. Revoke
        // access before that second read as well as before delivery.
        const clip = await readClipboardText(current).catch(() => null);
        if (!current()) return;
        if (clip === null) {
          // The next paste chord can use the WebView's clipboard event.
          // Its capture handler below applies this same review before xterm.
          runtime.nativePasteFallback = true;
          setNotice(
            `Clipboard access is blocked here — press ${pasteShortcutLabel(isMacPlatform())} to paste.`
          );
          return;
        }
        text = clip;
      }
      if (!text || !current()) return;
      setNotice(null);
      const review = terminalPaste(text, bracketedPaste(runtime.term));
      if (review.kind === 'block') {
        setNotice(review.message);
      } else if (review.kind === 'review') {
        const request = { key, title: tab.label || tab.title, review, current };
        pendingPaste.current = request;
        setPasteReview(request);
      } else if (review.text) {
        runtime.term.paste(review.text);
      }
    },
    [focusRuntime, setNotice],
  );

  const mountRuntime = useCallback(
    (key: number, container: HTMLDivElement) => {
      if (runtimesRef.current.has(key)) return;
      type WebHit = { id: string; uri: string; range?: IViewportRange; current: () => boolean };
      let hovered: WebHit | null = null;
      let pressed: WebHit | null = null;
      const hoverWeb = (uri: string, range: IViewportRange, encoded: boolean) => {
        const id = running();
        const owner = ownerRef.current;
        const { launch, outputRevision } = runtime;
        const cells = id && (encoded
          ? terminalBrowserDestination(uri) && terminalEncodedWebCells(term, uri, range)
          : publicTerminalAddress(uri) && terminalWebCells(term, uri, range, runtime.linkRows));
        hovered = id && cells ? {
          id, uri, range: encoded ? range : undefined,
          current: () => running() === id && launch === runtime.launch && owner === ownerRef.current &&
            (!encoded || outputRevision === runtime.outputRevision) && cells(),
        } : null;
      };
      const activateWeb = (event: MouseEvent, uri: string, range?: IViewportRange) => {
        event.preventDefault();
        const gesture = runtime.linkGestures.claim(event);
        if (!event.isTrusted || !gesture || !document.hasFocus() ||
            document.hidden || !term.textarea || document.activeElement !== term.textarea ||
            activeKeyRef.current !== key || pendingPaste.current || pasteBlockedRef.current ||
            menuValueRef.current || term.hasSelection() || !running()) return;
        const hit = hovered;
        if (!hit || hit.range !== range || (range && pressed !== hit) ||
            hit.uri !== uri || !hit.current() || !publicTerminalAddress(uri)) {
          setNotice('This terminal link is unavailable. Check the address and try again.');
          return;
        }
        const revision = ++actionRevision.current;
        const current = (buttonFocused: boolean) =>
          actionRevision.current === revision + Number(buttonFocused) && gesture() && hit.current() &&
          activeKeyRef.current === key && !menuValueRef.current && !pendingPaste.current &&
          !pasteBlockedRef.current && !document.hidden && document.hasFocus();
        const open = openWebLinkRef.current;
        if (open) open(uri, {
          id: hit.id, workspace: ownerRef.current.workspace, anchor: term.textarea, current,
          ...(range ? { encoded: true as const } : {}),
        });
        else if (!range) void openExternalUrl(uri).catch(() => {
          if (current(false)) setNotice('Could not open this external link.');
        });
      };
      const term = new Terminal({
        ...terminalOptions(appearanceRef.current, paletteRef.current, optionMetaRef.current),
        // Consume every OSC 8 target so xterm never falls back to window.open.
        // Its range belongs to this particular hover and activation pair.
        linkHandler: {
          allowNonHttpProtocols: true,
          activate: activateWeb,
          hover: (_event, uri, range) => hoverWeb(uri, range, true),
          leave: () => { hovered = null; },
        },
      });
      const fit = new FitAddon();
      term.loadAddon(fit);
      const linkRows = terminalLinkRows(term);
      term.loadAddon(new WebLinksAddon((event, uri) => activateWeb(event, uri), {
        hover: (_event, uri, range) => hoverWeb(uri, range, false),
        leave: () => { hovered = null; },
      }));
      // T103: one real SearchAddon per xterm instance. `highlightLimit` matches
      // the addon default; matches beyond it are not highlighted/counted.
      const search = new TerminalSearchAddon({ highlightLimit: TERMINAL_SEARCH_HIGHLIGHT_LIMIT });
      term.loadAddon(search);
      term.open(container);
      const runtime: TerminalRuntime = {
        term,
        fit,
        search,
        searchResults: { dispose: () => undefined },
        container,
        pendingInput: '',
        launch: 0,
        selectionRevision: 0,
        outputRevision: 0,
        nativePasteFallback: false,
        linkRows,
        linkGestures: terminalLinkGestures(term, container, isMacPlatform(), () => {
          const id = running();
          const owner = ownerRef.current;
          const launch = runtime.launch;
          pressed = hovered;
          if (!id || activeKeyRef.current !== key || menuValueRef.current ||
              pendingPaste.current || pasteBlockedRef.current) return null;
          linkRows.hold();
          return () => running() === id && runtime.launch === launch && owner === ownerRef.current &&
            activeKeyRef.current === key && !menuValueRef.current && !pendingPaste.current && !pasteBlockedRef.current;
        }),
        prompts: terminalPrompts(term, container),
      };
      runtime.searchResults = observeResults(key, runtime);
      runtimesRef.current.set(key, runtime);
      function running() {
        if (changing.current || !openRef.current || !visibleRef.current || runtimesRef.current.get(key) !== runtime) return null;
        const tab = tabsRef.current.find((candidate) => candidate.key === key);
        return tab?.status === 'running' ? tab.id : null;
      }
      if (openFileRef.current) {
        runtime.directories = terminalDirectories(term);
        runtime.fileLinks = term.registerLinkProvider(terminalFileProvider(
          term, isMacPlatform(), running, (location, id, directory) => {
            if (activeKeyRef.current !== key || menuValueRef.current) return;
            const owner = ownerRef.current;
            const revision = ++actionRevision.current;
            const current = () => revision === actionRevision.current && owner === ownerRef.current &&
              running() === id && activeKeyRef.current === key && !menuValueRef.current &&
              (!directory || directory.current());
            const link: TerminalFileLink = { id, workspace: owner.workspace };
            if (directory?.directoryHint) link.directoryHint = directory.directoryHint;
            openFileRef.current?.(location, link, current);
          }, runtime.directories, runtime.linkGestures, runtime.linkRows,
        ));
      }

      runtime.textInput = terminalTextInput(term, container, () => {
        const revision = actionRevision.current;
        const owner = ownerRef.current;
        const launch = runtime.launch;
        return (sentPreedit = false) => revision + Number(sentPreedit) === actionRevision.current && launch === runtime.launch &&
          owner === ownerRef.current && activeKeyRef.current === key && openRef.current &&
          visibleRef.current && !pendingPaste.current && !pasteBlockedRef.current;
      }, (text) => { void pasteFromClipboard(key, text); });
      // Output can replace a range in place. Never transfer new text through
      // a stale context menu or clear it when an older copy resolves.
      const changed = () => { runtime.selectionRevision++; };
      term.onSelectionChange?.(() => {
        changed();
        // A result event immediately reclaims selections made by Find.
        if (runtime.match) runtime.match.reselected = true;
      });
      let bufferType = term.buffer?.active.type;
      term.onWriteParsed?.(() => {
        runtime.outputRevision++;
        changed();
        if (runtimesRef.current.get(key) !== runtime) return;
        const next = term.buffer?.active.type;
        if (bufferType === next) return;
        bufferType = next;
        if (activeKeyRef.current === key) refreshFindHint((revision) => revision + 1);
      });
      term.onData((data) => {
        if (runtimesRef.current.get(key) !== runtime) return;
        const input = runtime.textInput ? runtime.textInput.toShell(data) : data;
        if (input !== undefined) handleTerminalData(key, input);
      });
      term.onResize(({ cols, rows }) => {
        changed();
        if (changing.current || runtimesRef.current.get(key) !== runtime) return;
        const tab = tabsRef.current.find((candidate) => candidate.key === key);
        if (tab?.id && tab.status === 'running') {
          void resizeTerminal(tab.id, cols, rows).catch(() => undefined);
        }
      });
      term.attachCustomKeyEventHandler((event) => {
        const code = event.code || event.key.toLowerCase();
        if (event.type === 'keyup') selectionKeys.release(event.key);
        if (event.type === 'keyup' || (event.type === 'keydown' && !event.repeat)) {
          navigationHeld.current.delete(event.key);
          if (code === copyHeld.current) copyHeld.current = null;
          if (code === shiftEnterHeld.current) shiftEnterHeld.current = null;
          if (event.key === 'Backspace') killLineHeld.current = false;
          if (event.key === 'F6') rawF6.current = null;
        }
        if (event.type !== 'keydown') return true;
        if (runtimesRef.current.get(key) !== runtime || activeKeyRef.current !== key ||
            changing.current || !openRef.current || !visibleRef.current) return false;
        if (event.repeat && copyHeld.current === code) {
          event.preventDefault();
          return false;
        }
        if (event.getModifierState?.('AltGraph') || event.isComposing || event.keyCode === 229 ||
            /^(Dead|Process|Unidentified|Compose)$/.test(event.key)) return true;
        if (event.repeat && (shiftEnterHeld.current === code ||
            (killLineHeld.current && event.key === 'Backspace'))) {
          event.preventDefault();
          return false;
        }
        // The effective panel chords (toggle and new terminal) must reach
        // the app-level keydown handler and must not be typed into the shell.
        const mac = isMacPlatform();
        const heldNavigation = navigationHeld.current.get(event.key);
        if (!heldNavigation && eventMatchesChords(event, toggleChordsRef.current, mac)) return false;
        if (!heldNavigation && selectionKeys.press(event, runtime, ownerRef.current, actionRevision.current, () =>
          !menuValueRef.current && !pendingPaste.current && !pasteBlockedRef.current &&
          !!focusedTerminalInput(runtime, event.target))) {
          event.preventDefault();
          return false;
        }
        const direction = promptShortcut(event, mac, keymapRef.current);
        const scroll = event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey &&
          !event.defaultPrevented && (event.key === 'Home' || event.key === 'End' ||
            event.key === 'PageUp' || event.key === 'PageDown') &&
          !keymapRef.current?.byChord['Shift+' + event.key];
        if (direction || scroll || heldNavigation) {
          // A key that started navigation stays out of the PTY at either
          // boundary, after modifier release and across pane changes.
          const current = !event.repeat || (heldNavigation?.runtime.deref() === runtime &&
            heldNavigation.launch === runtime.launch && heldNavigation.owner.deref() === ownerRef.current &&
            heldNavigation.revision === actionRevision.current);
          const allowed = current && running() && !menuValueRef.current && !pendingPaste.current &&
            !pasteBlockedRef.current && focusedTerminalInput(runtime, event.target);
          let handled = false;
          if (allowed && scroll && term.buffer.active.type === 'normal' && !term.hasSelection()) {
            // Keep two rows of context, just as when scrolling a selection.
            if (event.key === 'Home') term.scrollToTop();
            else if (event.key === 'End') term.scrollToBottom();
            else term.scrollLines(Math.max(1, term.rows - 2) * (event.key === 'PageUp' ? -1 : 1));
            handled = true;
          } else if (allowed && direction && !searchRef.current.open && runtime.prompts) {
            handled = runtime.prompts.jump(direction) || runtime.prompts.hasPrompt();
          }
          if (handled || heldNavigation) {
            if (!heldNavigation) navigationHeld.current.set(event.key, {
              runtime: new WeakRef(runtime), launch: runtime.launch,
              owner: new WeakRef(ownerRef.current), revision: actionRevision.current,
            });
            event.preventDefault();
            return false;
          }
        }
        if (findPress(event, term.buffer?.active.type ?? 'normal')) {
          const blocked = event.defaultPrevented || event.repeat || menuValueRef.current ||
            pendingPaste.current || pasteBlockedRef.current ||
            (term.textarea && !focusedTerminalInput(runtime, event.target));
          event.preventDefault();
          if (!blocked) openSearchRef.current();
          return false;
        }
        if (event.key === 'F6' && regionRef.current.move) {
          const { keys, move } = regionRef.current;
          const field = focusedTerminalInput(runtime, event.target);
          const plain = !event.altKey && !event.metaKey;
          const cycle = plain && !event.ctrlKey && !keys?.leader && (event.shiftKey ? keys?.reverse : keys?.forward);
          const shell = plain && event.ctrlKey && !event.shiftKey && keys?.shell;
          // Holding F6 through a focus change must never type into the next
          // pane, including when a leader leaves ordinary F6 with the PTY.
          const held = rawF6.current;
          const chord = chordFromEvent(event, mac);
          if (!field || pendingPaste.current || pasteBlockedRef.current || menuValueRef.current ||
              (event.repeat && (cycle || shell || held?.field.deref() !== field || held.launch !== runtime.launch ||
                held.owner.deref() !== ownerRef.current || held.chord !== chord))) {
            rawF6.current = null;
            event.preventDefault();
            return false;
          }
          if (cycle || shell) {
            if (running()) {
              if (shell && runtime.textInput?.armShellF6(event)) return true;
              if (cycle && !event.defaultPrevented) move(event);
            }
            event.preventDefault();
            return false;
          }
          if (!event.repeat) rawF6.current = {
            field: new WeakRef(field), owner: new WeakRef(ownerRef.current), launch: runtime.launch, chord,
          };
        }
        if (mac && event.key === 'Backspace' && event.metaKey && !event.shiftKey && !event.ctrlKey && !event.altKey) {
          // Command+Delete clears the input line in a macOS terminal.
          // Translate only the DEL emitted by this key in the same shell.
          killLineHeld.current = true;
          if (event.repeat || !running() || menuValueRef.current || searchRef.current.open ||
              pendingPaste.current || pasteBlockedRef.current || !focusedTerminalInput(runtime, event.target) ||
              !runtime.textInput?.armKillLine(event)) {
            event.preventDefault();
            return false;
          }
          return true;
        }
        if (event.key === 'Enter' && event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey) {
          // A held Shift+Enter must never turn into plain Enter after a
          // modifier release or pane change. Let xterm send this press once.
          shiftEnterHeld.current = code;
          if (event.repeat || menuValueRef.current || pendingPaste.current || pasteBlockedRef.current ||
              !focusedTerminalInput(runtime, event.target) || !runtime.textInput?.armShiftEnter(event)) {
            event.preventDefault();
            return false;
          }
          return true;
        }
        const copy = isTerminalCopyShortcut(event, mac);
        const clear = !mac && isWindowsPlatform() && windowsSelectionCopy(event);
        if (copy || clear) {
          if (term.hasSelection()) {
            const suppressed = event.defaultPrevented;
            event.preventDefault();
            copyHeld.current = code;
            if (!suppressed && !event.repeat && !menuValueRef.current && focusedTerminalInput(runtime, event.target)) {
              copySelection(key, captureSelection(key, runtime), clear);
            }
            return false;
          }
          if (copy) return false;
        }
        const insert = !mac && event.key === 'Insert' && event.shiftKey &&
          !event.altKey && !event.ctrlKey && !event.metaKey;
        const ctrlV = !mac && event.ctrlKey && !event.shiftKey && !event.altKey &&
          !event.metaKey && event.key.toLowerCase() === 'v' ? windowsPaste.current : null;
        if (isTerminalPasteShortcut(event, mac) || insert || ctrlV) {
          // Decline xterm's key translation, but leave the WebView's paste
          // default intact. The paste capture below owns the only read.
          if (term.textarea || event.target || insert || ctrlV) {
            const field = focusedTerminalInput(runtime, event.target);
            const id = running();
            if (!field || !id || event.defaultPrevented || event.repeat || menuValueRef.current ||
                pendingPaste.current || pasteBlockedRef.current) {
              event.preventDefault();
              if (field && !id) setNotice('Wait for a running terminal before pasting.');
              return false;
            }
            pasteGesture.current = { ctrlV, field: new WeakRef(field), owner: ownerRef.current, id,
              launch: runtime.launch, revision: ++actionRevision.current };
            return false;
          }
          // A keyboard callback without a DOM input cannot generate paste.
          // Keep the explicit clipboard path for those clients.
          if (runtime.nativePasteFallback) {
            runtime.nativePasteFallback = false;
            return true; // let our native paste capture handler read the clipboard
          }
          event.preventDefault();
          void pasteFromClipboard(key);
          return false;
        }
        return true;
      });
      // Measure once mounted (the pane is visible on creation).
      requestAnimationFrame(() => fitRuntime(key));
    },
    [captureSelection, copySelection, findPress, fitRuntime, handleTerminalData, observeResults, pasteFromClipboard, selectionKeys, setNotice],
  );

  const startTab = useCallback(
    async (key: number) => {
      const runtime = runtimesRef.current.get(key);
      if (!runtime || startingRef.current.has(runtime)) return;
      const request = requested.current.get(key);
      const origin = request?.owner;
      requested.current.delete(key);
      const changed = () => {
        if (origin === ownerRef.current) return false;
        runtime.pendingInput = '';
        updateTabs((current) => applyTerminalFailure(current, key,
          'Chat changed during startup. Retry in the displayed chat.'));
        return true;
      };
      if (changed() || !origin) return;
      const find = request?.focusAfterFind && searchInputRef.current
        ? new WeakRef(searchInputRef.current) : null;
      const revision = actionRevision.current;
      const { workspace, chat } = origin;
      const launch = ++runtime.launch;
      const ownsLaunch = () => mountedRef.current && workspaceRef.current === workspace &&
        runtimesRef.current.get(key) === runtime && runtime.launch === launch;
      startingRef.current.add(runtime);
      runtime.nativePasteFallback = false;
      try {
        fitRuntime(key);
        const cols = Math.max(2, Math.min(500, runtime.term.cols || 80));
        const rows = Math.max(1, Math.min(300, runtime.term.rows || 24));
        updateTabs((current) =>
          current.map((tab) =>
            tab.key === key
              ? {
                  ...tab,
                  status: 'starting',
                  id: null,
                  error: null,
                  exitCode: null,
                  exitSignal: null,
                }
              : tab,
          ),
        );
        let info: TerminalInfo;
        try {
          info = await openTerminal(cols, rows, chat, effectiveShellRef.current, workspace, true);
        } catch (reason) {
          if (ownsLaunch()) {
            runtime.pendingInput = '';
            updateTabs((current) =>
              applyTerminalFailure(current, key, terminalErrorMessage(reason)),
            );
          }
          return;
        }
        if (!ownsLaunch() || changed()) {
          // Closed or retargeted during launch. Never leave an orphan.
          void closeTerminal(info.id).catch(() => undefined);
          return;
        }
        // updateTabs publishes to the listener refs synchronously. The first
        // prompt and a fast exit may both arrive before attach resolves.
        updateTabs((current) => current.map((tab) =>
          tab.key === key ? { ...applyTerminalInfo(tab, info), status: 'starting' as const } : tab,
        ));
        const stillStarting = () => ownsLaunch() && tabsRef.current.some((tab) =>
          tab.key === key && tab.id === info.id && tab.status === 'starting');
        // An exit can enable Restart immediately. A late acknowledgement
        // must neither undo that exit nor affect the next launch.
        startingRef.current.delete(runtime);
        runtime.prompts?.start();
        runtime.directories?.start();
        runtime.bell = terminalBell(runtime.term,
          () => runtimesRef.current.get(key) === runtime && openRef.current && visibleRef.current && !document.hidden,
          (on) => {
            if (!mountedRef.current) return;
            setRinging((current) => {
              const next = new Set(current);
              if (on) next.add(info.id);
              else next.delete(info.id);
              return next;
            });
          },
        );
        try {
          if (chat) await attachTerminal(info.id, workspace, chat);
          else await attachTerminal(info.id, workspace);
        } catch (reason) {
          if (stillStarting()) {
            stopTerminalOutput(runtime);
            runtime.pendingInput = '';
            void closeTerminal(info.id).catch(() => undefined);
            updateTabs((current) => applyTerminalFailure(current, key, terminalErrorMessage(reason)));
          }
          return;
        }
        if (!stillStarting()) return;
        if (changed()) {
          stopTerminalOutput(runtime);
          void closeTerminal(info.id).catch(() => undefined);
          return;
        }
        updateTabs((current) =>
          current.map((tab) => (tab.key === key ? applyTerminalInfo(tab, info) : tab)),
        );
        // New Terminal means start typing there. Keep Find intact on failure,
        // retry or an ordinary tab switch. Wait for the activation frame, and
        // leave any subsequent interaction or change of focus alone.
        if (find) requestAnimationFrame(() => {
          const field = find.deref();
          if (!field || searchInputRef.current !== field || document.activeElement !== field ||
              !ownsLaunch() || ownerRef.current !== origin || activeKeyRef.current !== key ||
              actionRevision.current !== revision || !searchRef.current.open ||
              !openRef.current || !visibleRef.current || changing.current || document.hidden ||
              !document.hasFocus() || composing.current || menuValueRef.current ||
              pendingPaste.current || pasteBlockedRef.current || reviewRef.current ||
              !tabsRef.current.some(tab => tab.key === key && tab.id === info.id && tab.status === 'running')) return;
          closeSearch();
        });
        // The pane may have split, joined or resized while open/attach was
        // pending. fit() won't emit a second resize for the same dimensions.
        const attachedCols = Math.max(2, Math.min(500, runtime.term.cols || cols));
        const attachedRows = Math.max(1, Math.min(300, runtime.term.rows || rows));
        if (cols !== attachedCols || rows !== attachedRows) {
          void resizeTerminal(info.id, attachedCols, attachedRows).catch(() => undefined);
        }
        const pending = runtime.pendingInput;
        runtime.pendingInput = '';
        if (pending === null || (pending && new TextEncoder().encode(pending).length > MAX_START_INPUT)) {
          setNotice('Startup input exceeded 1 MiB. No input was sent.');
        } else if (pending) {
          void writeTerminal(info.id, pending).catch(() => {
            if (ownsLaunch()) setNotice('Could not send terminal startup input.');
          });
        }
      } finally {
        if (runtime.launch === launch) startingRef.current.delete(runtime);
      }
    },
    [closeSearch, fitRuntime, setNotice, updateTabs],
  );

  // T103: dispose the search addon + its result subscription together with the
  // terminal (explicitly, even though xterm also disposes loaded addons).
  const disposeRuntime = useCallback((runtime: TerminalRuntime) => {
    try {
      runtime.linkGestures.dispose();
      runtime.linkRows.dispose();
      runtime.textInput?.dispose();
      runtime.bell?.dispose();
      runtime.prompts?.dispose();
      runtime.directories?.dispose();
      runtime.fileLinks?.dispose();
      forgetMatch(runtime);
      runtime.searchResults.dispose();
    } catch {
      // Already disposed.
    }
    try {
      runtime.search.dispose();
    } catch {
      // Already disposed.
    }
    try {
      runtime.term.dispose();
    } catch {
      // Already disposed.
    }
  }, []);

  // T103: replace the SearchAddon attached to a terminal after its buffer was
  // cleared/reset. `term.clear()` does not invalidate the addon's internal
  // line cache (and leaves old result/decorations state behind), so a fresh
  // addon is the honest way to reset matches for the new buffer. The old
  // addon + result listener are disposed and a new listener is registered.
  const rebuildRuntimeSearch = useCallback((key: number, runtime: TerminalRuntime) => {
    try {
      forgetMatch(runtime);
      runtime.searchResults.dispose();
    } catch {
      // Already disposed.
    }
    try {
      runtime.search.dispose();
    } catch {
      // Already disposed.
    }
    const search = new TerminalSearchAddon({ highlightLimit: TERMINAL_SEARCH_HIGHLIGHT_LIMIT });
    runtime.search = search;
    runtime.searchResults = observeResults(key, runtime);
    try {
      runtime.term.loadAddon(search);
    } catch {
      // A disposed terminal is being torn down; nothing left to search.
    }
  }, [observeResults]);

  const canLaunch = useCallback(() => {
    if (changing.current || reviewRef.current || recovery === 'checking' || recovery === 'closing') return false;
    if (parkedTerminalLimit(projectsRef.current, tabsRef.current)) {
      if (!tabsRef.current.length) {
        // Capacity returning is not a request to start a new shell.
        suppressCreateRef.current = true;
        setRecovery('limited');
      } else setNotice('Terminal limit reached. Close another terminal to start a new one.');
      return false;
    }
    return true;
  }, [recovery, setNotice]);

  const createTab = useCallback(() => {
    if (!canLaunch()) return;
    const current = tabsRef.current;
    if (current.length >= TERMINAL_MAX_TABS) {
      setNotice(`Maximum of ${TERMINAL_MAX_TABS} terminals — close one first.`);
      return;
    }
    suppressCreateRef.current = false;
    const reserved = [...projectsRef.current.values()].flatMap(group => group.entries.map(entry => entry.tab));
    const key = nextTerminalTabKey([...current, ...reserved]);
    setRecovery('idle');
    requested.current.set(key, {
      owner: ownerRef.current,
      focusAfterFind: current.length > 0 && searchRef.current.open,
    });
    updateTabs((previous) => [...previous, createTerminalTab(key, workspaceRef.current)]);
    setActiveKey(key);
    setMenu(null);
    return key;
  }, [canLaunch, setActiveKey, setMenu, setNotice, updateTabs]);

  const activateTab = useCallback(
    (key: number) => {
      setMenu(null);
      if (activeKeyRef.current === key) {
        // T103: with the search bar open the query field keeps focus; Enter/↑/↓
        // continue to step matches in this tab.
        if (searchRef.current.open) searchInputRef.current?.focus();
        else focusRuntime(key);
        return;
      }
      setActiveKey(key);
    },
    [focusRuntime, setActiveKey, setMenu],
  );

  const chooseSplit = (action: TerminalSplitAction) => {
    const key = activeKeyRef.current;
    if (key === null || !openRef.current || !visibleRef.current ||
        activeKey !== key || workspaceRef.current !== workspacePath) return;
    const pair = splitRef.current;
    if (action === 'single' && pair) {
      setSplit(null);
      activateTab(key);
    } else if (action === 'other' && pair) {
      const peer = peerTerminal(pair, key);
      if (peer !== null) activateTab(peer);
    } else if ((panesRef.current?.clientWidth ?? 0) >= TERMINAL_SPLIT_MIN_WIDTH) {
      if (action === 'swap' && pair) {
        setSplit([pair[1], pair[0]]);
        activateTab(key);
      } else if (!pair && (action === 'new' || typeof action === 'number')) {
        const right = action === 'new' ? createTab() : action;
        if (right === undefined || right === key || !tabsRef.current.some((tab) => tab.key === right)) return;
        setSplit([key, right]);
        if (action !== 'new') activateTab(right);
      }
    }
  };

  // A pointer or keyboard focus entering the other xterm owns that shell
  // immediately. Don't redirect it to the previous pane's Find field (or
  // clear an unrelated selection before a Copy / Quote context action).
  const enterPane = useCallback((key: number) => {
    const previous = activeKeyRef.current;
    if (previous === null || key === previous || peerTerminal(splitRef.current, previous) !== key) return;
    if (searchRef.current.open) closeSearch(false);
    setActiveKey(key, true);
  }, [closeSearch, setActiveKey]);

  const removeParked = useCallback((id: string) => {
    for (const [workspace, project] of projectsRef.current) {
      const item = project.entries.find(entry => entry.tab.id === id);
      if (!item) continue;
      const remaining = projectSelection(project, other => other !== id);
      storeProject(workspace, remaining);
      disposeRuntime(item.runtime);
      if (!remaining && workspace === workspaceRef.current && openRef.current && !tabsRef.current.length) {
        suppressCreateRef.current = true;
        setRecovery('ended');
      }
      return;
    }
  }, [disposeRuntime, storeProject]);

  // A lost Close receipt cannot tell us whether the host ran the command.
  // Keep the detached emulator in the project registry (including its live
  // updater count), with no input route until an explicit verified Retry.
  const closeAttached = useCallback((workspace: string, entry: ParkedEntry) => {
    const previous = projectsRef.current.get(workspace);
    storeProject(workspace, previous
      ? { ...previous, entries: [...previous.entries, entry] }
      : { entries: [entry], active: entry.tab.key, split: null, ratio: 0.5 });
    const settle = (receipt: unknown) => {
      const group = projectsRef.current.get(workspace);
      // Exit can retire the entry and a new tab can reuse its numeric key.
      if (!mountedRef.current || !group?.entries.includes(entry)) return;
      if (typeof receipt === 'boolean') {
        // false means this exact host ID is already gone.
        removeParked(entry.tab.id);
        return;
      }
      storeProject(workspace, { ...group, entries: group.entries.map(item =>
        item === entry ? { ...item, closeState: 'unconfirmed' } : item) });
      if (workspace === workspaceRef.current && !openRef.current && visibleRef.current && !changing.current) {
        emitToast('error', 'Terminal close unconfirmed. Open Terminal and select Retry to check its status.');
      }
    };
    void closeTerminal(entry.tab.id).then(settle, () => settle(null));
  }, [removeParked, storeProject]);

  const closeTab = useCallback(
    (key: number) => {
      const current = tabsRef.current;
      const tab = current.find((candidate) => candidate.key === key);
      if (tab === undefined) return;
      const peer = peerTerminal(splitRef.current, key);
      const neighbour = peer ?? nextActiveKeyAfterClose(current, key);
      if (peer !== null) setSplit(null);
      const runtime = runtimesRef.current.get(key);
      runtimesRef.current.delete(key);
      containersRef.current.delete(key);
      requested.current.delete(key);
      if (retainProjects && runtime && tab.status === 'running' && tab.id) {
        runtime.linkGestures.revoke();
        runtime.nativePasteFallback = false;
        runtime.pendingInput = '';
        clearRuntimeSearch(runtime);
        runtime.container.remove();
        closeAttached(workspaceRef.current, { tab: { ...tab, id: tab.id }, runtime, closeState: 'closing' });
      } else {
        if (runtime) disposeRuntime(runtime);
        if (tab.id !== null) void closeTerminal(tab.id).catch(() => undefined);
      }
      updateTabs((previous) => previous.filter((candidate) => candidate.key !== key));
      setMenu(null);
      if (activeKeyRef.current === key) {
        setActiveKey(neighbour);
      }
      if (current.length <= 1) {
        // Hide the panel on the last visible close without waiting for IPC.
        // T103: closing the last terminal also closes the search bar.
        closeSearch(false);
        suppressCreateRef.current = true;
        onClosePanel();
        return;
      }
    },
    [clearRuntimeSearch, closeAttached, closeSearch, disposeRuntime, onClosePanel, retainProjects,
      setActiveKey, setMenu, setSplit, updateTabs],
  );

  const restartTab = useCallback(
    (key: number) => {
      const runtime = runtimesRef.current.get(key);
      const tab = tabsRef.current.find((item) => item.key === key);
      if (!tab || (tab.status !== 'error' && tab.status !== 'exited') || !canLaunch()) return;
      if (!runtime) {
        // Navigation can interrupt a new row before its first mount effect.
        requested.current.set(key, { owner: ownerRef.current });
        updateTabs(current => current.map(item => item === tab ? { ...item, status: 'starting', error: null } : item));
        return;
      }
      runtime.pendingInput = '';
      // T103: a restarted shell gets a fresh buffer — clear search decorations
      // and (when this is the searched tab) re-run the query against it.
      const searchWasOpen = searchRef.current.open && activeKeyRef.current === key;
      clearRuntimeSearch(runtime);
      try {
        stopTerminalOutput(runtime);
        runtime.term.reset();
      } catch {
        // A fresh shell still works even if reset failed.
      }
      // T103: reset() replaces the buffer; swap in a fresh SearchAddon so no
      // cached lines/results from the old buffer survive.
      rebuildRuntimeSearch(key, runtime);
      if (searchWasOpen) runSearchRef.current('restart');
      requested.current.set(key, { owner: ownerRef.current });
      updateTabs((current) =>
        current.map((tab) =>
          tab.key === key
            ? { ...createTerminalTab(key, workspaceRef.current || tab.cwd), label: tab.label }
            : tab,
        ),
      );
      setMenu(null);
      void startTab(key);
      if (searchWasOpen) searchInputRef.current?.focus();
      else focusRuntime(key);
    },
    [canLaunch, clearRuntimeSearch, focusRuntime, rebuildRuntimeSearch, setMenu, startTab, updateTabs],
  );

  // --- right-click menu ----------------------------------------------------

  // Two tabs can show the same chat. A menu belongs to the composer
  // available when it opened, even if a later tab offers quoting again.
  const quoteTarget = useMemo(() => onQuote && { add: onQuote }, [onQuote]);
  const closeMenu = useCallback(() => {
    const current = menuValueRef.current;
    setMenu(null);
    // A later frame would take focus back from the composer, another
    // terminal or an intervening approval. Restore only while we own it.
    if (current && menuRef.current?.contains(document.activeElement) &&
        !pasteBlockedRef.current && !pendingPaste.current && !document.hidden) {
      focusRuntime(current.key);
    }
  }, [focusRuntime, setMenu]);

  // xterm installs a document-level release handler on mousedown. Intercept
  // the override before that happens, never the end of an application's drag.
  const beginContextPress = (event: ReactMouseEvent, tab: TerminalTab) => {
    secondaryPress.current = null;
    if (event.button !== 2 && !(mac && event.button === 0 && event.ctrlKey)) return;
    const runtime = runtimesRef.current.get(tab.key);
    if (!runtime || !(event.target instanceof Node) || !runtime.container.contains(event.target)) return;
    const tracking = reportsMouse(tab, runtime);
    secondaryPress.current = {
      key: tab.key, id: tab.id, launch: runtime.launch, owner: ownerRef.current, tracking, shift: event.shiftKey,
    };
    if (tracking && event.shiftKey) {
      event.preventDefault();
      event.stopPropagation();
      enterPane(tab.key);
      focusRuntime(tab.key);
    }
  };

  const showMenu = useCallback(
    (tab: TerminalTab, pane: Element, anchorX: number, anchorY: number) => {
      const { key } = tab;
      const runtime = runtimesRef.current.get(key);
      if (!openRef.current || !visibleRef.current || pendingPaste.current || pasteBlockedRef.current ||
          document.hidden || composing.current) return;
      enterPane(key);
      if (activeKeyRef.current !== key) return;
      const selected = runtime?.term.hasSelection() ?? false;
      const selection = selected && runtime ? captureSelection(key, runtime) : null;
      const previousPrompt = runtime?.prompts?.canJump(-1) ?? false;
      const nextPrompt = runtime?.prompts?.canJump(1) ?? false;
      const width = 208;
      const height = previousPrompt || nextPrompt ? 394 : 330;
      const zoom = Number(getComputedStyle(pane).getPropertyValue('--ui-zoom')) || 1;
      const viewportWidth = window.innerWidth / zoom;
      const viewportHeight = window.innerHeight / zoom;
      // Keyboard-invoked contextmenu (Shift+F10) reports 0,0: anchor near the
      // focused pane instead so the menu opens on screen.
      if (anchorX === 0 && anchorY === 0) {
        const rect = pane.getBoundingClientRect();
        anchorX = Math.round(rect.left + 16);
        anchorY = Math.round(rect.top + 16);
      }
      const x = Math.max(8, Math.min(anchorX / zoom, viewportWidth - width - 8));
      const y = Math.max(8, Math.min(anchorY / zoom, viewportHeight - height - 8));
      setMenu({ x, y, key, selection, quoteTarget, selectionBlocked: selected && !selection, previousPrompt, nextPrompt });
    },
    [captureSelection, enterPane, quoteTarget, setMenu],
  );

  const openContextMenu = (event: ReactMouseEvent | ReactKeyboardEvent, tab: TerminalTab) => {
    event.preventDefault();
    event.stopPropagation();
    if (('repeat' in event && event.repeat) || touch.pending ||
        ('pointerType' in event.nativeEvent && event.nativeEvent.pointerType === 'touch')) return;
    const press = secondaryPress.current;
    secondaryPress.current = null;
    if ('button' in event && (event.button === 2 || (event.button === 0 && (press || event.ctrlKey)))) {
      // Some WebViews dispatch this on release. Neither a mode change nor
      // a new shell may turn an already reported press into a menu command.
      const runtime = runtimesRef.current.get(tab.key);
      if (press && (press.key !== tab.key || press.id !== tab.id || press.launch !== runtime?.launch ||
          press.owner !== ownerRef.current || activeKeyRef.current !== tab.key)) return;
      if (!(press?.shift ?? event.shiftKey) && (press?.tracking || reportsMouse(tab, runtime))) return;
    }
    showMenu(tab, event.currentTarget, 'clientX' in event ? event.clientX : 0, 'clientY' in event ? event.clientY : 0);
  };

  const beginTouch = (event: ReactPointerEvent, tab: TerminalTab) => {
    const { currentTarget: pane, clientX, clientY } = event;
    const screen = event.target instanceof Element && event.target.closest('.xterm-screen');
    const runtime = runtimesRef.current.get(tab.key);
    if (!screen || !runtime?.container.contains(screen) || event.defaultPrevented) return;
    // A compatibility mousedown on release clears the selection, or sends
    // a press to a mouse-reporting PTY. Neither belongs to this gesture.
    event.preventDefault();
    secondaryPress.current = null;
    if (tab.status !== 'running' || !tab.id) return;
    const { launch, term, selectionRevision } = runtime;
    const selected = term.hasSelection();
    const revision = actionRevision.current;
    const current = () => ownerRef.current === owner && actionRevision.current === revision &&
      !composing.current && !pasteBlockedRef.current && !pendingPaste.current && !menuValueRef.current &&
      openRef.current && visibleRef.current && !document.hidden && document.hasFocus() &&
      screen.isConnected && !screen.closest('[hidden], [inert], [aria-hidden="true"]') &&
      (!document.elementFromPoint || screen.contains(document.elementFromPoint(clientX, clientY))) &&
      runtimesRef.current.get(tab.key) === runtime && runtime.launch === launch &&
      tabsRef.current.some(row => row.key === tab.key && row.id === tab.id && row.status === 'running') &&
      term.buffer.active.type === 'normal' && !reportsMouse(tab, runtime) &&
      selected === term.hasSelection() && (!selected || selectionRevision === runtime.selectionRevision);
    touch.begin(event.nativeEvent, screen.getBoundingClientRect().height / term.rows, {
      current,
      scroll: lines => term.scrollLines(lines),
      tap: () => {
        enterPane(tab.key);
        if (activeKeyRef.current !== tab.key) return;
        if (selected) term.clearSelection();
        focusRuntime(tab.key);
      },
      hold: () => {
        // Blurring a focus-reporting shell (including the opposite pane)
        // would send CSI O. Never send PTY input as a side effect of holding.
        for (const { term } of runtimesRef.current.values()) {
          if (term.textarea === document.activeElement && term.modes.sendFocusMode) return;
        }
        showMenu(tab, pane, clientX, clientY);
      },
    });
  };

  const handleMenuAction = useCallback(
    (action: TerminalMenuAction) => {
      const current = menuValueRef.current;
      if (current === null || current.key !== activeKeyRef.current || !openRef.current ||
          !visibleRef.current || pasteBlockedRef.current || pendingPaste.current || document.hidden) return;
      const runtime = runtimesRef.current.get(current.key);
      setMenu(null);
      if ((action === 'copy' || action === 'quote') && !current.selection?.current()) {
        setNotice('Terminal selection changed. Select the text again.');
        return;
      }
      switch (action) {
        case 'copy': {
          focusRuntime(current.key);
          copySelection(current.key, current.selection, false);
          return;
        }
        case 'quote': {
          const draft = quoteTarget && current.quoteTarget === quoteTarget
            ? terminalQuoteDraft(current.selection?.read() ?? '') : null;
          if (draft && quoteTarget && quoteTarget.add(draft) !== false) {
            if (current.selection?.current()) runtime?.term.clearSelection();
          } else if (current.selection?.current()) {
            focusRuntime(current.key);
          }
          return;
        }
        case 'paste':
          void pasteFromClipboard(current.key);
          return;
        case 'select-all':
          runtime?.term.selectAll();
          focusRuntime(current.key);
          return;
        case 'find':
          // T103: open (or refocus) the in-panel search for the active tab.
          openSearch();
          return;
        case 'previous-prompt':
        case 'next-prompt':
          if (searchRef.current.open) closeSearch(false);
          runtime?.prompts?.jump(action === 'previous-prompt' ? -1 : 1);
          focusRuntime(current.key);
          return;
        case 'clear':
          // Check the live buffer at activation, including keyboard clicks.
          // A full-screen application may have started with the menu open.
          if (runtime?.term.buffer.active.type !== 'normal') {
            focusRuntime(current.key);
            return;
          }
          runtime.linkRows.clear();
          runtime.term.clear();
          runtime.prompts?.start();
          runtime.directories?.clear();
          // T103: the cleared buffer invalidates the old match count; swap in
          // a fresh SearchAddon (its line cache would otherwise still hold the
          // pre-clear rows) and re-run the live query on the new buffer.
          rebuildRuntimeSearch(current.key, runtime);
          if (searchRef.current.open && current.key === activeKeyRef.current) {
            runSearchRef.current('restart');
            // Keep the search interaction active: focus stays in the query
            // field (Esc still closes the bar and returns to the terminal).
            searchInputRef.current?.focus();
            return;
          }
          focusRuntime(current.key);
          return;
        case 'new':
          createTab();
          return;
        case 'close':
          closeTab(current.key);
          return;
        default:
          return;
      }
    },
    [
      closeTab,
      closeSearch,
      copySelection,
      createTab,
      focusRuntime,
      quoteTarget,
      openSearch,
      pasteFromClipboard,
      rebuildRuntimeSearch,
      setMenu,
      setNotice,
    ],
  );

  const handleMenuKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLDivElement>) => {
      if (event.nativeEvent.isComposing || event.keyCode === 229) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        closeMenu();
        return;
      }
      if (event.key === 'Tab') {
        // The menu is a transient popup: Tab closes it and returns to the terminal.
        event.preventDefault();
        event.stopPropagation();
        closeMenu();
        return;
      }
      if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp' && event.key !== 'Home' && event.key !== 'End') {
        return;
      }
      const items = Array.from(
        menuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ??
          [],
      );
      if (items.length === 0) return;
      event.preventDefault();
      event.stopPropagation();
      const currentIndex = items.indexOf(document.activeElement as HTMLButtonElement);
      let nextIndex: number;
      if (event.key === 'Home') nextIndex = 0;
      else if (event.key === 'End') nextIndex = items.length - 1;
      else if (event.key === 'ArrowDown') nextIndex = currentIndex < 0 ? 0 : (currentIndex + 1) % items.length;
      else nextIndex = currentIndex <= 0 ? items.length - 1 : currentIndex - 1;
      items[nextIndex]?.focus();
    },
    [closeMenu],
  );

  // --- effects -------------------------------------------------------------

  // Listen to the host's terminal channels once. Every handler reads live state
  // through refs, so the listeners never need to be re-subscribed.
  useEffect(() => {
    let disposed = false;
    const stops: Array<() => void> = [];
    const dispose = () => {
      disposed = true;
      for (const stop of stops.splice(0)) stop();
    };
    const attached = (stop: () => void) => {
      if (disposed) return stop();
      if (stops.push(stop) === 2) setListeners('ready');
    };
    const failed = () => {
      if (disposed) return;
      dispose();
      setListeners('failed');
    };
    const onOutput = (event: TerminalOutputEvent) => {
      if (disposed) return;
      const tab = tabsRef.current.find((candidate) => candidate.id === event.id);
      if (tab?.status === 'exited' || tab?.status === 'error') return;
      let runtime = tab && runtimesRef.current.get(tab.key);
      if (!tab) {
        for (const project of projectsRef.current.values()) {
          runtime = project.entries.find(item => item.tab.id === event.id)?.runtime;
          if (runtime) break;
        }
      }
      if (!runtime) return;
      const bytes = decodeTerminalBase64(event.data_base64);
      if (bytes.length > 0) {
        runtime.outputRevision++;
        runtime.term.write(bytes);
      }
    };
    const onExit = (event: TerminalExitEvent) => {
      if (disposed) return;
      const tab = tabsRef.current.find((item) => item.id === event.id);
      if (!tab) {
        removeParked(event.id);
        return;
      }
      if (tab.status === 'exited') return;
      const runtime = runtimesRef.current.get(tab.key);
      if (runtime) {
        stopTerminalOutput(runtime);
        runtime.pendingInput = '';
      }
      if (tab.key === activeKeyRef.current) actionRevision.current++;
      updateTabs((current) => applyTerminalExit(current, event));
      if (menuValueRef.current?.key === tab.key) setMenu(null);
    };
    // A cold panel can mount with open=true. Wait for both subscriptions
    // before creating a PTY so a slow event bridge cannot miss its output.
    void listenTerminalOutput(onOutput).then(attached, failed);
    void listenTerminalExit(onExit).then(attached, failed);
    return dispose;
  }, [setMenu, updateTabs, listenerAttempt, removeParked]);

  const connecting = listeners !== 'ready' ||
    (preferredShell !== 'default' && shellListLoading && tabs.length === 0);
  useLayoutEffect(() => {
    if (!connecting && open && visible) onConnected?.();
  }, [connecting, open, visible, onConnected]);

  useImperativeHandle(newTabRef, () => (workspace: string) => {
    if (connecting || reviewRef.current || workspace !== workspacePath || workspaceRef.current !== workspace ||
        ownerRef.current !== owner || changing.current) return;
    if (!tabsRef.current.length) {
      if (!retainProjects || !openRef.current || !visibleRef.current) return;
      const parked = projectsRef.current.get(workspace);
      if (parked) {
        if (recovery === 'idle' && !parked.entries.some(entry => entry.closeState)) retryResume(value => value + 1);
        return;
      }
      if (recovery !== 'ended' && recovery !== 'limited') return;
    } else if (suppressCreateRef.current) return;
    createTab();
  }, [workspacePath, owner, connecting, createTab, recovery, retainProjects]);

  // Mount xterm.js instances for new tabs and start their PTYs.
  useEffect(() => {
    if (!visible || projectChanging || (retainProjects && !open)) return;
    for (const tab of tabs) {
      if (runtimesRef.current.has(tab.key) || !requested.current.has(tab.key)) continue;
      const host = containersRef.current.get(tab.key);
      if (!host) continue;
      const container = retainProjects ? document.createElement('div') : host;
      if (container !== host) {
        container.className = 'terminal-session';
        host.appendChild(container);
      }
      mountRuntime(tab.key, container);
      void startTab(tab.key);
    }
  }, [tabs, visible, projectChanging, retainProjects, open, mountRuntime, startTab]);

  // Lazily create the first terminal when the panel opens on an empty list.
  useEffect(() => {
    if (!open) {
      suppressCreateRef.current = false;
      return;
    }
    if (!visible || projectChanging || projectsRef.current.has(workspacePath) || workspacePath.trim().length === 0) return;
    if (suppressCreateRef.current) return;
    if (tabsRef.current.length > 0) return;
    // T96: a non-default shell waits for the availability list so a stale or
    // unavailable preference falls back to Default before spawning. The
    // default shell (`$SHELL`) never waits — existing T28 behaviour is intact.
    if (connecting) return;
    createTab();
  }, [open, visible, projectChanging, workspacePath, tabs.length, createTab, connecting]);

  // T96: refresh shell availability whenever the panel becomes visible again.
  // Settings → Terminal has its own shell-list load; a Retry there (or a
  // transient failure at boot) must not leave this panel stuck on the fallback
  // Default for new tabs. The initial fetch from `useTerminalShells` covers
  // the first mount; only false → true visibility transitions retry here.
  const panelShown = open && visible;
  const panel = useRef<HTMLElement>(null);
  const resize = useTerminalResize(panel, panelShown && !connecting, owner);
  const wasPanelShownRef = useRef(panelShown);
  useEffect(() => {
    if (panelShown && !wasPanelShownRef.current) retryShellList();
    wasPanelShownRef.current = panelShown;
  }, [panelShown, retryShellList]);

  // T103: hiding/closing the panel closes the search bar and clears its
  // highlights (the shells, buffers and remembered query stay alive for the
  // next time the bar is opened).
  useEffect(() => {
    if (panelShown) return;
    const active = activeKeyRef.current;
    if (active !== null) runtimesRef.current.get(active)?.linkGestures.revoke();
    actionRevision.current++;
    setMenu(null);
    if (searchRef.current.open) closeSearch(false);
  }, [panelShown, closeSearch, setMenu]);

  // Detach only running emulators on a workbench switch. Their host containers
  // and listeners remain alive but are absent from the page and the input map.
  // Standalone clients still dispose the entire outgoing panel as before.
  useLayoutEffect(() => {
    const previous = workspaceRef.current;
    if (previous === workspacePath && visitRef.current === projectVisit) return;
    workspaceRef.current = workspacePath;
    visitRef.current = projectVisit;
    requested.current.clear();
    actionRevision.current++;
    const oldIds: string[] = [];
    const entries: Parked['entries'] = [];
    for (const tab of tabsRef.current) {
      const runtime = runtimesRef.current.get(tab.key);
      if (retainProjects && runtime && tab.status === 'running' && tab.id) {
        runtime.linkGestures.revoke();
        runtime.nativePasteFallback = false;
        runtime.pendingInput = '';
        clearRuntimeSearch(runtime);
        runtime.container.remove();
        entries.push({ tab: { ...tab, id: tab.id }, runtime });
      } else {
        if (runtime) disposeRuntime(runtime);
        if (tab.id !== null) oldIds.push(tab.id);
      }
    }
    // A passive visit or interrupted verification has no attached layout.
    // Only newly parked terminals can replace the saved split and divider.
    if (entries.length) {
      const prior = projectsRef.current.get(previous);
      storeProject(previous, {
        entries: prior ? prior.entries.concat(entries) : entries, ratio, split: splitRef.current,
        active: activeKeyRef.current ?? prior?.active ?? entries[0]!.tab.key,
      });
    }
    runtimesRef.current.clear();
    containersRef.current.clear();
    setRatio(0.5);
    setNotice(null);
    setSearchState(DEFAULT_SEARCH_UI_STATE);
    setSearchResult(EMPTY_TERMINAL_SEARCH_RESULT);
    setSearchError(null);
    setRinging(new Set());
    updateTabs(() => []);
    setActiveKey(null);
    setSplit(null);
    setMenu(null);
    if (oldIds.length || !retainProjects) void closeAllTerminals(oldIds).catch(() => undefined);
  }, [workspacePath, projectVisit, retainProjects, clearRuntimeSearch, disposeRuntime, ratio, setActiveKey, setSplit,
    setMenu, setNotice, storeProject, updateTabs]);

  // A launch still in open/attach has no retained identity. Invalidate its
  // buffered input synchronously, including during a slow project transition.
  useLayoutEffect(() => {
    if (!retainProjects || (open && visible && !projectChanging)) return;
    for (const tab of tabsRef.current) {
      if (tab.status !== 'starting') continue;
      requested.current.delete(tab.key);
      const runtime = runtimesRef.current.get(tab.key);
      if (runtime) {
        runtime.launch++;
        startingRef.current.delete(runtime);
        runtime.pendingInput = '';
        stopTerminalOutput(runtime);
      }
      if (tab.id) void closeTerminal(tab.id).catch(() => undefined);
      updateTabs(current => applyTerminalFailure(current, tab.key, 'Terminal start interrupted. Retry to start again.'));
    }
  }, [retainProjects, open, visible, projectChanging, updateTabs]);

  // Only a deliberate panel open or Retry may authorize parked terminals.
  // A path string alone cannot establish that a checkout still exists.
  const trigger = useRef({ open: false, retry: 0 });
  useLayoutEffect(() => {
    if (!retainProjects || connecting) return;
    const explicitRetry = retry !== trigger.current.retry;
    const requested = open && (!trigger.current.open || explicitRetry);
    trigger.current = { open, retry };
    if (!open || !visible || projectChanging || pasteBlocked) {
      setRecovery('idle');
      return;
    }
    const group = projectsRef.current.get(workspacePath);
    if (requested && !tabsRef.current.length && (group || parkedTerminalLimit(projectsRef.current))) {
      // While verification is pending, terminal keystrokes must not end up
      // in the chat editor. The user can still move away deliberately.
      panel.current?.focus({ preventScroll: true });
    }
    if (!requested || !group || group.entries.some(entry =>
        entry.closeState === 'closing' || (entry.closeState === 'unconfirmed' && !explicitRetry))) {
      setRecovery(current => current === 'checking' ? 'idle' : current);
      return;
    }
    if (closingProjects.current.has(workspacePath)) {
      setRecovery('closing');
      return;
    }
    const ids = group.entries.map(entry => entry.tab.id);
    if (!validTerminalCandidates(ids)) {
      setRecovery('idle');
      return;
    }
    // A delayed response must not retain an emulator after it exits.
    const submitted = new WeakSet(group.entries);
    const origin = document.activeElement;
    let cancelled = false;
    setRecovery('checking');
    void resumeTerminals(ids, workspacePath).then(reply => {
      if (cancelled) return;
      const current = projectsRef.current.get(workspacePath);
      if (!current) return; // An exit already removed the final terminal.
      setRecovery('idle');
      const valid = verifiedTerminalIds(ids, reply);
      if (!valid || current.entries.some(item => !submitted.has(item))) return;
      const restored = projectSelection(current, id => valid.has(id));
      if (!restored) return;
      const empty = tabsRef.current.length === 0;
      storeProject(workspacePath, projectSelection(current, id => !valid.has(id)));
      for (const { tab, runtime } of restored.entries) {
        runtimesRef.current.set(tab.key, runtime);
        const { fontFamily, fontSize, lineHeight, cursorStyle, cursorBlink, theme, macOptionIsMeta } =
          terminalOptions(appearanceRef.current, paletteRef.current, optionMetaRef.current);
        runtime.term.options = { fontFamily, fontSize, lineHeight, cursorStyle, cursorBlink, theme, macOptionIsMeta };
      }
      updateTabs(current => [...current, ...restored.entries.map(entry => entry.tab)]);
      if (empty) {
        setActiveKey(restored.active, document.activeElement !== origin && document.activeElement !== document.body);
        setSplit(restored.split);
        setRatio(restored.ratio);
      }
    }, () => {
      if (!cancelled && projectsRef.current.has(workspacePath)) setRecovery('idle');
    });
    return () => { cancelled = true; };
  }, [open, visible, retainProjects, projectChanging, pasteBlocked, connecting, workspacePath, owner,
    retry, setActiveKey, setSplit, storeProject, updateTabs]);

  const unavailable = projects.get(workspacePath);
  const closePending = unavailable?.entries.some(entry => entry.closeState === 'closing');
  // Freeze exact entries before dispatch, and release only the same entries
  // on acknowledgement. An intervening exit can already have retired one.
  const closeReviewed = (targets: typeof others.targets, background: boolean) => {
    const affected = new Set(targets.map(target => target.workspace));
    if (targets.some(({ workspace }) => closingProjects.current.has(workspace))) return;
    const entries = targets.flatMap(({ workspace, id }) => {
      const entry = projectsRef.current.get(workspace)?.entries.find(row => row.tab.id === id);
      return entry ? [{ workspace, entry }] : [];
    });
    if (entries.length !== targets.length || entries.some(({ entry }) => entry.closeState === 'closing')) return;
    for (const path of affected) closingProjects.current.add(path);
    if (background) setClosingOthers(true);
    else setRecovery('closing');
    void Promise.all(entries.map(async ({ workspace, entry }) => {
      try {
        const receipt = await closeTerminal(entry.tab.id);
        if (typeof receipt === 'boolean' && mountedRef.current &&
            projectsRef.current.get(workspace)?.entries.includes(entry)) {
          removeParked(entry.tab.id);
        }
      } catch { /* Keep an unacknowledged terminal available for a fresh review. */ }
    })).then(() => {
      for (const path of affected) closingProjects.current.delete(path);
      if (!mountedRef.current) return;
      if (affected.has(workspaceRef.current)) setRecovery(current => current === 'closing' ? 'idle' : current);
      if (!background) return;
      setClosingOthers(false);
      if (owner !== ownerRef.current || !openRef.current || !visibleRef.current || changing.current) return;
      const failed = entries.filter(({ workspace, entry }) =>
        projectsRef.current.get(workspace)?.entries.includes(entry)).length;
      setNotice(failed ? 'Some terminals could not be closed. Review the remaining terminals to try again.' :
        entries.length === 1 ? 'Closed 1 terminal.' : 'Closed ' + entries.length + ' terminals.');
    });
  };

  const closeUnavailable = () => {
    if (!unavailable || projectsRef.current.get(workspacePath) !== unavailable ||
        owner !== ownerRef.current || changing.current || pasteBlockedRef.current ||
        !openRef.current || !visibleRef.current || closingProjects.current.has(workspacePath)) return;
    if (!tabsRef.current.length) panel.current?.focus({ preventScroll: true });
    closeReviewed(unavailable.entries.map(({ tab }) => ({ workspace: workspacePath, id: tab.id })), false);
  };

  // Only opening or explicitly activating a terminal may move focus.
  // A late attach, resize, or close of another tab must leave the user's
  // current editor, context action or pane selection alone.
  useEffect(() => {
    const interaction = paneInteraction.current;
    paneInteraction.current = false;
    if (!open || !visible || activeKey === null || interaction) return;
    const origin = document.activeElement;
    const frame = requestAnimationFrame(() => {
      if (activeKeyRef.current !== activeKey || menuValueRef.current ||
          (origin !== document.activeElement && document.activeElement !== document.body)) return;
      if (searchRef.current.open) searchInputRef.current?.focus();
      else focusRuntime(activeKey);
    });
    return () => cancelAnimationFrame(frame);
  }, [open, visible, activeKey, focusRuntime]);

  // T103: focus + select the query whenever the search bar opens (⌘F, toolbar
  // button, right-click menu or re-opening with a remembered query).
  useEffect(() => {
    if (!search.open) return;
    const input = searchInputRef.current;
    if (input !== null) {
      input.focus();
      input.select();
    }
  }, [search.open]);

  // T103: live search. Runs after the mount effect above, so a tab created in
  // this commit already has its runtime/SearchAddon. A changed query extends
  // the current match when it still matches (`start`); opening the bar, a tab
  // switch or a toggle change restarts from the top of the active buffer.
  // T114: a palette change restarts the search with decorations for the new
  // actual palette (same query/toggles, highlights stay visible).
  useEffect(() => {
    const previous = previousSearchRef.current;
    previousSearchRef.current = { ...search, activeKey, palette, temporary: !!selectionSource };
    if (!search.open) return;
    const queryChanged = previous.query !== search.query;
    const flagsChanged =
      previous.caseSensitive !== search.caseSensitive ||
      previous.regex !== search.regex ||
      previous.wholeWord !== search.wholeWord;
    const opened = !previous.open;
    const retargeted = previous.activeKey !== activeKey;
    const paletteChanged = previous.palette !== palette;
    if (retargeted && previous.open && previous.activeKey !== null) {
      const previousRuntime = runtimesRef.current.get(previous.activeKey);
      if (previousRuntime) clearRuntimeSearch(previousRuntime, findOwnsSelection(previousRuntime));
    }
    if (opened && selectionSource) {
      runTerminalSearch('selection');
    } else if (opened || retargeted || flagsChanged || paletteChanged || previous.temporary !== !!selectionSource) {
      runTerminalSearch('restart');
    } else if (queryChanged) runTerminalSearch('start');
  }, [search, activeKey, visible, tabs.length, palette, selectionSource, clearRuntimeSearch, runTerminalSearch]);

  // Measure the actual dock, which can change width independently from the
  // window (sidebar, file drawer, zoom). Keep the chosen ratio while compact.
  useLayoutEffect(() => {
    const element = panesRef.current;
    if (!panelShown || !element) return;
    const measure = () => setWidth(element.clientWidth);
    measure();
    if (typeof ResizeObserver === 'undefined') {
      window.addEventListener('resize', measure);
      return () => window.removeEventListener('resize', measure);
    }
    let frame = 0;
    const observer = new ResizeObserver(() => {
      measure();
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(fitActive);
    });
    observer.observe(element);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
    };
  }, [panelShown, connecting, fitActive]);

  useEffect(() => {
    if (!panelShown) return;
    const frame = requestAnimationFrame(fitActive);
    return () => cancelAnimationFrame(frame);
  }, [activeKey, panelShown, split, width, layout?.left, resize.height, resize.zoom, fitActive]);

  // Sync xterm theme + code font with the app's live appearance settings
  // (`data-resolved-scheme` covers System→Light OS switches, `data-theme-preset`
  // covers curated presets (T40); `style` covers Settings → code font changes).
  // T114: the theme comes from the palette preference — `auto` follows the
  // resolved scheme + preset, explicit palettes stay pinned. When `auto`
  // follows a scheme switch and the search bar is open, restart the search so
  // its highlight decorations match the new canvas.
  const observedThemeKeyRef = useRef<string>(
    `${currentResolvedScheme()}:${currentThemePreset()}`,
  );
  useEffect(() => {
    const root = document.documentElement;
    const applyAppearance = () => {
      const scheme = currentResolvedScheme();
      const preset = currentThemePreset();
      const theme = terminalPaletteTheme(paletteRef.current, scheme, preset);
      // T109: `system` follows the app's live `--font-mono`; a curated family
      // keeps its own fixed stack (the observer must never override it).
      const appearance = resolveTerminalAppearance(
        appearanceRef.current,
        readTerminalSystemMono(),
      );
      const pixels = terminalPixelFontSize(appearance.fontSize);
      for (const runtime of runtimesRef.current.values()) {
        runtime.term.options.theme = theme;
        runtime.term.options.fontFamily = appearance.fontFamily;
        runtime.term.options.fontSize = pixels;
      }
      const nextSurface = currentPaletteSurface(paletteRef.current);
      const nextSurfaceKey = `${nextSurface.background}|${nextSurface.foreground}`;
      if (nextSurfaceKey !== paletteSurfaceKeyRef.current) {
        paletteSurfaceKeyRef.current = nextSurfaceKey;
        setPaletteSurfaceRevision((value) => value + 1);
      }
      const themeKey = `${scheme}:${preset}`;
      const previousThemeKey = observedThemeKeyRef.current;
      observedThemeKeyRef.current = themeKey;
      if (
        paletteRef.current === 'auto' &&
        previousThemeKey !== themeKey &&
        searchRef.current.open
      ) {
        runSearchRef.current('restart');
      }
      requestAnimationFrame(() => fitActive());
    };
    const observer = new MutationObserver(applyAppearance);
    observer.observe(root, { attributes: true, attributeFilter: ['data-resolved-scheme', 'data-theme-preset', 'style'] });
    return () => observer.disconnect();
  }, [fitActive]);

  // T114: palette changes repaint every mounted xterm (visible or hidden) in
  // place — only `options.theme` changes, so there is no fit/PTY resize, no
  // shell restart and the scrollback/search state stays intact. New tabs pick
  // the palette up through `paletteRef` in `mountRuntime`.
  const appliedPaletteRef = useRef<TerminalPalettePreference>(palette);
  useEffect(() => {
    if (appliedPaletteRef.current === palette) return;
    appliedPaletteRef.current = palette;
    const theme = terminalPaletteTheme(
      palette,
      currentResolvedScheme(),
      currentThemePreset(),
    );
    for (const runtime of runtimesRef.current.values()) {
      try {
        runtime.term.options.theme = theme;
      } catch {
        // A disposed runtime is already gone from the map; skip it.
      }
    }
  }, [palette]);

  // T96/T109: apply font size and the T109 appearance (font family, line
  // height, cursor style/blink) live to every mounted xterm. Setting these
  // options reflows cells/rows; `fit()` recalculates cols/rows and xterm's
  // `onResize` handler sends the new size to the PTY. Scrolled-up views keep
  // their anchor line where the buffer still allows it. Cursor-only changes
  // still run the same best-effort fit/anchor path (a no-op when metrics did
  // not change) so all appearance controls share one live-update pipeline.
  const appliedAppearanceRef = useRef({
    fontSize,
    fontFamily,
    lineHeight,
    cursorStyle,
    cursorBlink,
  });
  useEffect(() => {
    const applied = appliedAppearanceRef.current;
    const fontSizeChanged = applied.fontSize !== fontSize;
    const fontFamilyChanged = applied.fontFamily !== fontFamily;
    const lineHeightChanged = applied.lineHeight !== lineHeight;
    const cursorStyleChanged = applied.cursorStyle !== cursorStyle;
    const cursorBlinkChanged = applied.cursorBlink !== cursorBlink;
    if (
      !fontSizeChanged &&
      !fontFamilyChanged &&
      !lineHeightChanged &&
      !cursorStyleChanged &&
      !cursorBlinkChanged
    ) {
      return;
    }
    appliedAppearanceRef.current = {
      fontSize,
      fontFamily,
      lineHeight,
      cursorStyle,
      cursorBlink,
    };
    const fontFamilyStack = terminalFontStack(fontFamily, readTerminalSystemMono());
    const saved = Array.from(runtimesRef.current.entries()).map(([key, runtime]) => {
      const buffer = runtime.term.buffer?.active;
      const viewportY = buffer?.viewportY ?? 0;
      const atBottom = buffer === undefined || viewportY >= buffer.baseY;
      try {
        if (fontSizeChanged) runtime.term.options.fontSize = terminalPixelFontSize(fontSize);
        if (fontFamilyChanged) runtime.term.options.fontFamily = fontFamilyStack;
        if (lineHeightChanged) runtime.term.options.lineHeight = lineHeight;
        if (cursorStyleChanged) runtime.term.options.cursorStyle = cursorStyle;
        if (cursorBlinkChanged) runtime.term.options.cursorBlink = cursorBlink;
      } catch {
        // A disposed runtime is already gone from the map; skip it below.
      }
      return { key, runtime, viewportY, atBottom };
    });
    const frame = requestAnimationFrame(() => {
      for (const entry of saved) {
        if (runtimesRef.current.get(entry.key) !== entry.runtime) continue;
        const element = entry.runtime.container;
        if (element.isConnected && element.clientWidth >= 2 && element.clientHeight >= 2) {
          try {
            entry.runtime.fit.fit();
          } catch {
            // Hidden/zero-size panes fit again when they become visible.
          }
        }
        if (!entry.atBottom) {
          try {
            const buffer = entry.runtime.term.buffer?.active;
            const target = Math.min(entry.viewportY, buffer?.baseY ?? entry.viewportY);
            entry.runtime.term.scrollToLine(Math.max(0, target));
          } catch {
            // Scroll preservation is best-effort; a failed call must not break the terminal.
          }
        }
      }
      requestAnimationFrame(() => fitActive());
    });
    return () => cancelAnimationFrame(frame);
  }, [fontSize, fontFamily, lineHeight, cursorStyle, cursorBlink, fitActive]);

  // Follow alternate-screen transitions without reopening the menu or
  // moving the keyboard selection to a different action under the user's hand.
  useLayoutEffect(() => {
    if (!menu) return;
    const buffer = runtimesRef.current.get(menu.key)?.term.buffer;
    const sync = () => {
      if (menuValueRef.current !== menu) return;
      const enabled = buffer?.active.type === 'normal';
      if (!enabled && document.activeElement === clearButton.current) {
        menuRef.current?.focus({ preventScroll: true });
      }
      setClearEnabled(enabled);
    };
    sync();
    const changes = buffer?.onBufferChange(sync);
    return () => changes?.dispose();
  }, [menu]);

  // Take focus at commit. Even an immediate arrow key or Escape now
  // belongs to the menu, without a frame of shell input or a late refocus.
  useLayoutEffect(() => {
    const popup = menuRef.current;
    if (!popup || !menu || menuValueRef.current !== menu) return;
    const first = popup.querySelector<HTMLButtonElement>('[role="menuitem"]:not(:disabled)');
    (first ?? popup).focus({ preventScroll: true });
    const outside = (event: Event) => {
      if (event.target instanceof Node && popup.contains(event.target)) return;
      if (menuValueRef.current === menu) setMenu(null);
    };
    window.addEventListener('pointerdown', outside, true);
    window.addEventListener('focusin', outside, true);
    window.addEventListener('blur', outside);
    return () => {
      window.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('focusin', outside, true);
      window.removeEventListener('blur', outside);
    };
  }, [menu, setMenu]);

  // Cleanup on unmount: never leave shells behind when the app shell goes away.
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      for (const runtime of runtimesRef.current.values()) {
        disposeRuntime(runtime);
      }
      runtimesRef.current.clear();
      containersRef.current.clear();
      const oldIds = tabsRef.current.flatMap((tab) => tab.id === null ? [] : [tab.id]);
      for (const project of projectsRef.current.values()) {
        for (const { tab, runtime } of project.entries) {
          disposeRuntime(runtime);
          oldIds.push(tab.id);
        }
      }
      projectsRef.current = new Map();
      tabsRef.current = [];
      if (oldIds.length) void closeAllTerminals(oldIds).catch(() => undefined);
    };
  }, [disposeRuntime]);

  useEffect(
    () => () => {
      if (noticeTimerRef.current !== null) clearTimeout(noticeTimerRef.current);
    },
    [],
  );

  const renameTab = (key: number, label: string) => {
    updateTabs((current) => current.map((tab) => tab.key === key ? { ...tab, label: label || undefined } : tab));
  };

  const moveTab = (key: number, destination: number) => {
    if (!panelShown || workspacePath !== workspaceRef.current) return;
    updateTabs((current) => {
      const from = current.findIndex((item) => item.key === key);
      const to = current.findIndex((item) => item.key === destination);
      if (from < 0 || to < 0 || from === to) return current;
      const next = current.slice();
      next.splice(from, 1);
      next.splice(to, 0, current[from]);
      return next;
    });
  };

  // A press can close a tab, finish a rename or dismiss Find before its
  // repeats arrive. Keep repeats in the field that started the press. In
  // particular, held Enter must never submit a line in a newly focused PTY.
  function captureActivation(event: ReactKeyboardEvent<HTMLElement>) {
    const { key, target } = event;
    // Releasing Ctrl/Command or Shift first must not type the held bracket
    // into the next shell, even if the new pane is running a full-screen app.
    if (paneKeyHeld.current && (event.code || key) === paneKeyHeld.current) {
      if (!event.repeat || event.type === 'keyup') paneKeyHeld.current = '';
      else if (!event.nativeEvent.isComposing && event.keyCode !== 229) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
    }
    if ((key !== 'Enter' && key !== ' ' && key !== 'Escape') ||
        !(target instanceof Element) || !event.currentTarget.contains(target)) return;
    const code = event.code === 'NumpadEnter' ? event.code : key;
    const held = repeatInputs.current;
    if (event.type === 'keyup' || !event.repeat) held.delete(code);
    if (event.type === 'keyup' || event.nativeEvent.isComposing || event.keyCode === 229) return;
    if (!event.repeat) {
      if (target.matches('input, textarea')) held.set(code, new WeakRef(target));
    } else if (held.get(code)?.deref() !== target) {
      event.preventDefault();
      event.stopPropagation();
    }
  }

  // --- T103: search UI handlers --------------------------------------------

  const handlePanelKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLElement>) => {
      // xterm has already decided which keys to send to the application.
      // Never reinterpret a fullscreen program's Ctrl+F as a toolbar press.
      if (event.defaultPrevented || (event.target instanceof Element && event.target.closest('.terminal-xterm')) ||
          !findPress(event.nativeEvent, 'controls')) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat && !pendingPaste.current && !pasteBlockedRef.current) openSearch();
    },
    [findPress, openSearch],
  );

  const handleSearchQueryChange = useCallback((event: ChangeEvent<HTMLInputElement>) => {
    actionRevision.current++;
    // Never trim: spaces are meaningful in terminal output (indentation, etc.).
    const query = event.target.value;
    const source = selectionRef.current;
    if (source && query) {
      setTemporary((current) => current?.source === source ? { ...current, query } : current);
      return;
    }
    if (source) setTemporary(null);
    setSearchState((current) => ({ ...current, query }));
  }, []);

  const toggleSearchFlag = useCallback((flag: keyof TerminalSearchFlags) => {
    const source = selectionRef.current;
    if (source) {
      if (flag !== 'regex') setTemporary((current) => current?.source === source
        ? { ...current, [flag]: !current[flag] } : current);
      return;
    }
    setSearchState((current) => ({ ...current, [flag]: !current[flag] }));
  }, []);

  const handleSearchInputKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLInputElement>) => {
      if (findPress(event.nativeEvent, 'controls')) {
        // Pressing Find inside the query selects it again.
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) event.currentTarget.select();
        return;
      }
      // Let an IME composition own its keys (Enter/arrow/Escape cancel the
      // composition); never step matches mid-compose.
      if (event.nativeEvent.isComposing || event.keyCode === 229) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        closeSearch(true);
        return;
      }
      const direction = terminalSearchDirectionForKey(event);
      if (direction !== null) {
        event.preventDefault();
        event.stopPropagation();
        runSearchRef.current(direction);
      }
    },
    [closeSearch, findPress],
  );

  const handleSearchBarKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLDivElement>) => {
      if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
          event.getModifierState('AltGraph')) return;
      // Local Find bars own the fixed chords only while focused. The PTY
      // keeps Ctrl+G, and custom session Find steps stay in the transcript.
      if (matchesFixedFindNext(event, mac) || matchesFixedFindPrevious(event, mac)) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat && document.activeElement === event.target && searchRef.current.open &&
            !changing.current && !pasteBlockedRef.current && !pendingPaste.current && !menuValueRef.current &&
            openRef.current && visibleRef.current && !document.hidden) {
          runSearchRef.current(event.shiftKey ? 'previous' : 'next');
        }
        return;
      }
      if (event.key !== 'Escape') return;
      // Esc from a toggle/nav button closes the bar and restores terminal focus
      // (the input handles its own Esc and stops propagation first).
      event.preventDefault();
      event.stopPropagation();
      closeSearch(true);
    },
    [closeSearch, mac],
  );

  const keepSearchFocus = useCallback((event: ReactMouseEvent<HTMLButtonElement>) => {
    // Clicking a toggle/next/previous button must not blur the query field, so
    // typing continues to edit the query after a mouse click.
    event.preventDefault();
  }, []);

  const shown = open && visible && workspacePath === workspaceRef.current && projectVisit === visitRef.current;
  const atLimit = parkedTerminalLimit(projects, tabs);
  const copyHint = mac ? '⌘C' : 'Ctrl+Shift+C';
  const blockedHint = menu?.selectionBlocked ? 'Select visible terminal text only.' : undefined;
  const pasteHint = pasteShortcutLabel(mac);
  const findBuffer = activeKey === null ? undefined : runtimesRef.current.get(activeKey)?.term.buffer?.active.type;
  const shortcuts = findKeys[findBuffer ?? 'normal'];
  const findHint = terminalSearchShortcutLabel(mac, shortcuts);
  const deferred = searchResult === null && searchError === null && search.query.length > 0;
  const pauseHint = deferred
    ? 'Find paused to keep your terminal selection. Press Enter in the Find field or choose Previous or Next.'
    : undefined;
  const selectionHint = [
    selection && 'Temporary selection search. Close to restore your last search or clear to start a new one.',
    pauseHint,
  ].filter(Boolean).join(' ') || undefined;
  const searchStatus = deferred
    ? { text: 'Find paused', tone: 'idle' }
    : terminalSearchStatus(search.query, searchResult ?? EMPTY_TERMINAL_SEARCH_RESULT, searchError);
  const canStepSearch =
    searchError === null && search.query.length > 0 && (deferred || (searchResult?.resultCount ?? 0) > 0);
  const tabSide = (key: number): 'left' | 'right' | undefined =>
    layout && split ? key === split[0] ? 'left' : key === split[1] ? 'right' : undefined : undefined;
  const active = tabs.find((tab) => tab.key === activeKey);
  // Keep Previous, Next and Close in the tab strip. On narrower panels
  // the query floats over spare space without changing PTY dimensions.
  const compactSearch = width < 700;
  const searchWidth = layout && split
    ? activeKey === split[0] ? layout.available - layout.left : layout.left
    : width;
  const searchSlot = compactSearch ? 90 : 448;

  // The search addon refreshes after 200 ms of quiet. A busy log may
  // never pause. Coalesce parsed frames into at most one additional scan
  // per 750 ms, scoped to the exact visible search and attached shell.
  useEffect(() => {
    if (!shown || projectChanging || pasteBlocked || pasteReview || review || menu ||
        !search.open || !search.query || searchError || deferred || active?.status !== 'running') return;
    const runtime = runtimesRef.current.get(active.key);
    if (!runtime) return;
    const launch = runtime.launch;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let parsedAt = 0;
    const parsed = runtime.term.onWriteParsed?.(() => {
      parsedAt = performance.now();
      if (timer !== undefined) return;
      timer = setTimeout(() => {
        timer = undefined;
        if (performance.now() - parsedAt >= 200 || document.hidden || !document.hasFocus() ||
            ownerRef.current !== owner || searchRef.current !== search || activeKeyRef.current !== active.key ||
            runtimesRef.current.get(active.key) !== runtime || runtime.launch !== launch ||
            !tabsRef.current.includes(active) || !visibleRef.current || !openRef.current || changing.current ||
            pendingPaste.current || pasteBlockedRef.current || reviewRef.current || menuValueRef.current ||
            composing.current) return;
        if (!runtime.search.canRefresh(search.query) ||
            !searchInputRef.current?.closest('.terminal-search')?.contains(document.activeElement)) return;
        runTerminalSearch('refresh');
      }, 750);
    });
    return () => {
      parsed?.dispose();
      clearTimeout(timer);
    };
  }, [shown, projectChanging, pasteBlocked, pasteReview, review, menu, search, searchError, deferred,
    active, owner, runTerminalSearch]);

  const terminalId = shown && !review && !menu && !search.open && workspacePath === workspaceRef.current &&
    active?.status === 'running' ? active.id : null;
  const focusKeys = terminalId && onMoveRegion && !pasteBlocked ? regionKeys : undefined;
  const regions = inputRef && (!focusKeys?.leader || leader) ? focusKeys : undefined;
  const regionHint = regions?.hint ?? focusKeys?.shellHint;
  const paneChords = regions?.chords ?? [
    ...(leader?.keymap.bindings.terminalLeader ?? []),
    ...(focusKeys?.shell ? [mac ? 'Ctrl+F6' : 'Mod+F6'] : []),
  ];
  useImperativeHandle(inputRef, () => (workspace: string) => {
    if ((!regions?.forward && !regions?.reverse) || !active ||
        workspace !== workspacePath || workspace !== workspaceRef.current ||
        owner !== ownerRef.current || !openRef.current || !visibleRef.current ||
        active.key !== activeKeyRef.current || pendingPaste.current || pasteBlockedRef.current ||
        menuValueRef.current || searchRef.current.open) return null;
    const tab = tabsRef.current.find(candidate => candidate.key === active.key);
    const runtime = runtimesRef.current.get(active.key);
    const field = runtime?.term.textarea;
    return tab?.status === 'running' && tab.id === terminalId && field?.isConnected &&
      runtime?.container.contains(field) ? field : null;
  }, [active, owner, regions, terminalId, workspacePath]);
  const prefix = useTerminalLeader(leader, terminalId, (action) => {
    if (action === 'findInSession') {
      openSearch();
    } else if (action === 'nextTab' || action === 'prevTab') {
      const index = tabs.findIndex((tab) => tab.key === activeKey);
      if (index < 0 || tabs.length < 2) return;
      const offset = action === 'nextTab' ? 1 : -1;
      activateTab(tabs[(index + offset + tabs.length) % tabs.length].key);
    } else {
      leader?.run(action);
    }
  }, () => setNotice('No navigation shortcut matched. Terminal leader cancelled.'), regions ? onMoveRegion : undefined);
  // The tab menu lives in the global menu host. Bind its actions to this
  // visit and tab list, including exits published before React paints.
  const canUseTabMenu = useCallback(() =>
    ownerRef.current === owner && tabsRef.current === tabs && activeKeyRef.current === activeKey &&
    openRef.current && visibleRef.current && !changing.current && !composing.current &&
    !menuValueRef.current && !pendingPaste.current && !pasteBlockedRef.current && !reviewRef.current &&
    !projectChanging && !pasteBlocked && !pasteReview && !prefix.hint,
  [owner, tabs, activeKey, projectChanging, pasteBlocked, pasteReview, prefix.hint]);

  function selectTerminalTab(target: TerminalTab, focusShell = false) {
    if (!openRef.current || !visibleRef.current || workspaceRef.current !== workspacePath ||
        ownerRef.current !== owner || keymapRef.current !== map || composing.current ||
        menuValueRef.current || pendingPaste.current || pasteBlockedRef.current || prefix.hint ||
        (leader && !leader.available()) || !active || activeKeyRef.current !== active.key ||
        tabsRef.current !== tabs || !tabs.includes(target)) return false;
    // Failed and exited tabs remain selectable. Switching to one never
    // starts another PTY. Click and Enter still focus a running terminal.
    if (focusShell && target.status === 'running') activateTab(target.key);
    else {
      setActiveKey(target.key, true);
      if (focusShell) panel.current?.querySelector<HTMLButtonElement>('#terminal-tab-' + target.key)?.focus({ preventScroll: true });
    }
    return true;
  }

  function switchShellTab(event: ReactKeyboardEvent<HTMLDivElement>, tab: TerminalTab, runtime: TerminalRuntime) {
    if (!map || leader || !terminalId || tabs.length < 2 || !event.shiftKey || event.defaultPrevented ||
        runtime.term.buffer.active.type !== 'normal' || reportsMouse(tab, runtime) ||
        !focusedTerminalInput(runtime, event.target)) return false;
    const step = terminalPaneStep(event.nativeEvent, map);
    if (!step) return false;
    event.preventDefault();
    event.stopPropagation();
    if (event.repeat) return true;
    paneKeyHeld.current = event.code || event.key;
    if (!changing.current && !document.querySelector(blockedOverlay + ',dialog[open]')) {
      const index = tabs.indexOf(tab);
      selectTerminalTab(tabs[(index + step + tabs.length) % tabs.length], true);
    }
    return true;
  }

  const hideHint = shortcut.length > 0 ? `Hide terminal · ${shortcut}` : 'Hide terminal';

  const otherLabel = others.targets.length === 1 ? 'Manage 1 terminal in another project' :
    'Manage ' + others.targets.length + ' terminals in other projects';
  const reviewAllowed = shown && !connecting && !pasteBlocked && !projectChanging && !menu && !pasteReview &&
    !prefix.hint && !closingOthers && recovery !== 'checking' && recovery !== 'closing' &&
    ![...projects].some(([path, group]) => path !== workspacePath && group.entries.some(entry => entry.closeState === 'closing')) &&
    tabs.every(tab => tab.status !== 'starting');
  const reviewCurrent = reviewAllowed && review?.list === others && review.owner === owner &&
    review.tabs === tabs && review.active === activeKey;
  function showReview(anchor: HTMLElement) {
    if (!reviewAllowed || !anchor.isConnected || reviewRef.current || composing.current ||
        ownerRef.current !== owner || projectsRef.current !== projects || tabsRef.current !== tabs ||
        !openRef.current || !visibleRef.current || pendingPaste.current || pasteBlockedRef.current ||
        document.hidden || document.querySelector('[aria-modal="true"], dialog[open]')) return;
    const next = { list: others, owner, tabs, active: activeKey, anchor };
    reviewRef.current = next;
    setReview(next);
  }
  const dismissReview = useCallback((request: Review, returnFocus: boolean) => {
    if (reviewRef.current !== request) return;
    reviewRef.current = null;
    if (returnFocus) reviewFocus.current = request.anchor;
    setReview(null);
  }, []);
  function closeOtherTerminals(request: Review, slots: number[]) {
    if (request !== reviewRef.current || !reviewCurrent || request.owner !== ownerRef.current ||
        request.tabs !== tabsRef.current || request.active !== activeKeyRef.current ||
        projectsRef.current !== projects || !openRef.current || !visibleRef.current ||
        pendingPaste.current || changing.current || document.hidden || composing.current) return;
    const targets = selectedTerminals(request.list, slots);
    if (!targets || targets.some(({ workspace, id }) => workspace === workspaceRef.current ||
        tabsRef.current.some(tab => tab.id === id))) return;
    dismissReview(request, true);
    closeReviewed(targets, true);
  }
  useLayoutEffect(() => {
    if (!review) {
      const anchor = reviewFocus.current;
      reviewFocus.current = null;
      if (!anchor || !shown || pasteBlocked || projectChanging || document.hidden) return;
      const target = anchor.isConnected && !anchor.matches(':disabled') ? anchor :
        panel.current?.querySelector<HTMLElement>('.terminal-tab-main[aria-selected="true"]') ?? panel.current;
      target?.focus({ preventScroll: true });
      return;
    }
    if (!reviewCurrent) {
      const same = review.owner === owner && shown && !projectChanging && !pasteBlocked;
      dismissReview(review, same);
      if (same) setNotice('Terminals changed. Review the remaining tabs before closing them.');
      return;
    }
    const abandon = () => dismissReview(review, false);
    const hidden = () => { if (document.hidden) abandon(); };
    window.addEventListener('blur', abandon);
    document.addEventListener('visibilitychange', hidden);
    return () => {
      window.removeEventListener('blur', abandon);
      document.removeEventListener('visibilitychange', hidden);
    };
  }, [dismissReview, review, reviewCurrent, shown, pasteBlocked, projectChanging, owner, setNotice]);

  if (connecting && !parked.length) return shown ? <TerminalStatus
    failed={listeners === 'failed'}
    retry={() => {
      setListeners('pending');
      setListenerAttempt((value) => value + 1);
    }}
    onClose={onClosePanel}
  /> : null;

  return (
    <section
      ref={panel}
      data-terminal-open={open}
      className={`terminal-panel${shown ? '' : ' is-hidden'}${resize.dragging ? ' is-resizing' : ''}`}
      style={
        {
          ...(shown ? { height: `${resize.height}px` } : {}),
          '--terminal-font-size': `${fontSize}px`,
          '--terminal-font-family': terminalFontStack(fontFamily, readTerminalSystemMono()),
        } as CSSProperties
      }
      aria-label="Terminal"
      inert={projectChanging}
      tabIndex={retainProjects && !tabs.length ? -1 : undefined}
      aria-hidden={!shown}
      data-testid="terminal-panel"
      data-terminal-state={shown ? 'open' : 'closed'}
      data-terminal-font-family={fontFamily}
      data-terminal-line-height={String(lineHeight)}
      data-terminal-cursor-style={cursorStyle}
      data-terminal-cursor-blink={cursorBlink ? 'true' : 'false'}
      data-terminal-palette={palette}
      onKeyDownCapture={captureActivation}
      onKeyUpCapture={captureActivation}
      onBlurCapture={() => repeatInputs.current.clear()}
      onKeyDown={handlePanelKeyDown}
    >
      <div
        className="terminal-resize-handle"
        role="separator"
        aria-orientation="horizontal"
        aria-label="Resize terminal panel"
        aria-valuemin={resize.min}
        aria-valuemax={resize.max}
        aria-valuenow={resize.height}
        aria-valuetext={resize.height + ' pixels'}
        tabIndex={0}
        title="Drag to resize terminal · ↑/↓ resize, Home/End min/max · double-click to reset"
        data-testid="terminal-resize-handle"
        onPointerDown={resize.begin}
        onDoubleClick={resize.reset}
        onKeyDown={resize.keyDown}
      />
      <div className="terminal-tabstrip">
        <TerminalTabs key={workspacePath} tabs={tabs} ringing={ringing} active={activeKey} shown={shown}
          width={search.open ? width - searchSlot : width}
          newTabShortcut={newTabShortcut} newTabAria={newTabAria} canUseTabMenu={canUseTabMenu}
          navigation={map && { keymap: map, select: selectTerminalTab, rovingFocus: true }}
          side={tabSide} activate={activateTab} close={closeTab} create={createTab} move={moveTab} rename={renameTab} notice={setNotice} />
        {search.open && shown && tabs.length > 0 && (
          <div
            className="terminal-search"
            data-compact={compactSearch || undefined}
            data-active-side={activeKey === null ? undefined : tabSide(activeKey)}
            style={{ width: searchSlot }}
            role="search"
            aria-label="Find in terminal"
            data-testid="terminal-search"
            onBlurCapture={() => { actionRevision.current++; }}
            onPointerDownCapture={() => { actionRevision.current++; }}
            onKeyDownCapture={() => { actionRevision.current++; }}
            onKeyDown={handleSearchBarKeyDown}
          >
            <div className="terminal-search-query"
              data-narrow={searchWidth < 320 || undefined}
              style={layout ? { maxWidth: searchWidth - 24 } : undefined}>
              <Search size={14} className="terminal-search-icon" aria-hidden="true" />
              <input
                key={selection ? 'selection' : 'typed'}
                ref={bindSearchInput}
                type="text"
                className="terminal-search-input"
                aria-label="Find in terminal"
                placeholder="Find in terminal"
                title={selectionHint}
                aria-description={selectionHint}
                value={search.query}
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                data-testid="terminal-search-input"
                onChange={handleSearchQueryChange}
                onKeyDown={handleSearchInputKeyDown}
              />
              <span
                className={`terminal-search-status${
                  searchStatus.tone === 'no-match' || searchStatus.tone === 'error' ? ' is-empty' : ''
                }${searchStatus.tone === 'error' ? ' is-error' : ''}`}
                role="status"
                aria-live="polite"
                data-testid="terminal-search-status"
                data-tone={searchStatus.tone}
                title={searchError !== null ? 'Invalid regular expression' : pauseHint}
              >
                {searchStatus.text}
              </span>
              <span className="terminal-search-toggles" role="group" aria-label="Search options">
                <button
                  type="button"
                  className="terminal-search-button"
                  aria-label="Case sensitive"
                  aria-pressed={search.caseSensitive}
                  title="Case sensitive"
                  data-testid="terminal-search-case"
                  onMouseDown={keepSearchFocus}
                  onClick={() => toggleSearchFlag('caseSensitive')}
                >
                  <CaseSensitive size={15} strokeWidth={1.9} aria-hidden="true" />
                </button>
                <button
                  type="button"
                  className="terminal-search-button"
                  aria-label="Regular expression"
                  aria-pressed={search.regex}
                  disabled={!!selection}
                  title={selection ? 'Clear the selection search before typing a pattern.' : 'Regular expression (regex)'}
                  data-testid="terminal-search-regex"
                  onMouseDown={keepSearchFocus}
                  onClick={() => toggleSearchFlag('regex')}
                >
                  <Regex size={15} strokeWidth={1.9} aria-hidden="true" />
                </button>
                <button
                  type="button"
                  className="terminal-search-button"
                  aria-label="Whole word"
                  aria-pressed={search.wholeWord}
                  title="Whole word"
                  data-testid="terminal-search-whole-word"
                  onMouseDown={keepSearchFocus}
                  onClick={() => toggleSearchFlag('wholeWord')}
                >
                  <WholeWord size={15} strokeWidth={1.9} aria-hidden="true" />
                </button>
              </span>
            </div>
            <span className="terminal-search-divider" aria-hidden="true" />
            <button
              type="button"
              className="terminal-search-button"
              aria-label="Previous match"
              title={'Previous match (Shift+Enter / ↑ / ' + fixedShortcutLabel('findPrevious', mac) + ')'}
              aria-keyshortcuts={ariaKeyshortcuts(['Mod+Shift+G', 'Ctrl+Shift+G'], mac)}
              data-testid="terminal-search-previous"
              disabled={!canStepSearch}
              onMouseDown={keepSearchFocus}
              onClick={() => runSearchRef.current('previous')}
            >
              <ChevronUp size={15} strokeWidth={1.9} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="terminal-search-button"
              aria-label="Next match"
              title={'Next match (Enter / ↓ / ' + fixedShortcutLabel('findNext', mac) + ')'}
              aria-keyshortcuts={ariaKeyshortcuts(['Mod+G', 'Ctrl+G'], mac)}
              data-testid="terminal-search-next"
              disabled={!canStepSearch}
              onMouseDown={keepSearchFocus}
              onClick={() => runSearchRef.current('next')}
            >
              <ChevronDown size={15} strokeWidth={1.9} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="terminal-search-button terminal-search-close"
              aria-label="Close search"
              title="Close search (Esc)"
              data-testid="terminal-search-close"
              onClick={() => closeSearch(true)}
            >
              <X size={14} strokeWidth={2} aria-hidden="true" />
            </button>
          </div>
        )}
        <div className="terminal-panel-actions">
          {shown && others.targets.length > 0 && (
            <button type="button" className="terminal-panel-action terminal-other-projects"
              aria-label={otherLabel} title={otherLabel} aria-haspopup="dialog"
              data-testid="terminal-other-projects" disabled={!reviewAllowed}
              onClick={event => showReview(event.currentTarget)}>
              <Folders size={14} aria-hidden="true" />
              {others.targets.length}
            </button>
          )}
          {shown && active && (
            <TerminalSplitButton
              key={[active.key, !!split, width < TERMINAL_SPLIT_MIN_WIDTH, tabs.length].join('-')}
              tabs={tabs}
              active={active.key}
              compact={width < TERMINAL_SPLIT_MIN_WIDTH}
              split={!!split}
              onChoose={chooseSplit}
            />
          )}
          <button
            type="button"
            className="terminal-panel-action"
            aria-label="Find in terminal"
            aria-pressed={search.open}
            title={findHint ? `Find in terminal · ${findHint}` : 'Find in terminal'}
            aria-keyshortcuts={shortcuts.length ? ariaKeyshortcuts(shortcuts, mac) : undefined}
            data-testid="terminal-search-button"
            disabled={tabs.length === 0}
            onClick={() => {
              if (searchRef.current.open) closeSearch(true);
              else openSearch();
            }}
          >
            <Search size={15} strokeWidth={1.9} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="terminal-panel-action"
            aria-label="Hide terminal"
            title={regionHint ? hideHint + ' · ' + regionHint : hideHint}
            data-testid="terminal-hide-button"
            onClick={onClosePanel}
          >
            <ChevronDown size={15} strokeWidth={1.9} aria-hidden="true" />
          </button>
        </div>
      </div>
      {shown && !projectChanging && !pasteBlocked && (recovery === 'checking' || recovery === 'closing' || unavailable ? (
        recovery === 'checking' || recovery === 'closing' || closePending ?
          <div className="terminal-projects" role="status">{recovery === 'checking' ? 'Verifying terminals…' : 'Closing terminals…'}</div> :
          unavailable && <TerminalProjects
            unconfirmed={unavailable.entries.some(entry => entry.closeState === 'unconfirmed')}
            key={unavailable.entries.map(entry => entry.tab.key).join('-')}
            count={unavailable.entries.length} retry={() => retryResume(value => value + 1)} close={closeUnavailable} />
      ) : recovery === 'ended' ? (
        <div className="terminal-projects" role="status">The terminals have closed. Choose New terminal to start again.</div>
      ) : atLimit && !tabs.length ? (
        <div className="terminal-projects terminal-project-limit">
          <span role="status" id="terminal-project-limit">Terminal limit reached.</span>
          <button type="button" className="button" aria-haspopup="dialog"
            aria-describedby="terminal-project-limit" disabled={!reviewAllowed}
            onClick={event => showReview(event.currentTarget)}>Manage terminals</button>
        </div>
      ) : recovery === 'limited' && !tabs.length ? (
        <div className="terminal-projects" role="status">Space available. Choose New terminal to start a shell.</div>
      ) : null)}
      <div
        ref={panesRef}
        className="terminal-panes"
        data-terminal-palette-bg={paletteSurface.background}
        data-split={layout ? 'active' : split ? 'compact' : undefined}
        data-active-side={activeKey === null ? undefined : tabSide(activeKey)}
        style={{
          background: paletteSurface.background,
          '--terminal-split-ink': paletteSurface.foreground,
          '--terminal-left': layout && layout.left + 'px',
          '--terminal-right-start': layout && layout.left + TERMINAL_DIVIDER + 'px',
        } as CSSProperties}
        onContextMenu={(event) => event.preventDefault()}
      >
        {/* Preserve the updater's per-shell count without rendering parked terminal content. */}
        {parked.map(tab => <span key={'parked-' + tab.key} hidden data-terminal-key={tab.key} data-status="running" />)}
        {/* Reordering the strip must never physically detach a live xterm. */}
        {[...tabs].sort((a, b) => a.key - b.key).map((tab) => {
          const selected = tab.key === activeKey;
          const side = tabSide(tab.key);
          return (
            <div
              key={tab.key}
              id={`terminal-pane-${tab.key}`}
              role="tabpanel"
              aria-labelledby={`terminal-tab-${tab.key}`}
              className={`terminal-pane${selected ? ' is-active' : ''}`}
              data-testid="terminal-pane"
              data-terminal-key={tab.key}
              data-status={tab.status}
              data-side={side}
              aria-hidden={!selected && !side}
              onPointerDownCapture={(event) => {
                if (event.pointerType === 'touch') beginTouch(event, tab);
                else if (side) enterPane(tab.key);
              }}
              onFocusCapture={() => side && enterPane(tab.key)}
              aria-description={selected ? regionHint || undefined : undefined}
              aria-keyshortcuts={selected && terminalId ? ariaKeyshortcuts(paneChords, mac) : undefined}
              onMouseDownCapture={(event) => {
                const runtime = runtimesRef.current.get(tab.key);
                if (runtime && event.button === 0 && !(mac && event.ctrlKey)) {
                  selectionKeys.pointer(runtime.term, event.nativeEvent);
                }
                beginContextPress(event, tab);
              }}
              onContextMenuCapture={(event) => openContextMenu(event, tab)}
              onMouseDown={(event) => {
                if (event.button === 0 && (event.target as HTMLElement).closest('.terminal-overlay') === null) {
                  // Clicking anywhere in the terminal (padding, scrollbar,
                  // xterm viewport) should put keyboard focus into the shell.
                  enterPane(tab.key);
                  focusRuntime(tab.key);
                  // The browser would blur xterm again on bare pane padding.
                  // Leave native gestures on every child (including scrollbars) alone.
                  if (event.target === event.currentTarget && !event.shiftKey &&
                      !event.altKey && !event.ctrlKey && !event.metaKey) {
                    const runtime = runtimesRef.current.get(tab.key);
                    if (runtime && focusedTerminalInput(runtime, document.activeElement)) event.preventDefault();
                  }
                }
              }}
            >
              <div
                className="terminal-xterm"
                data-testid="terminal-xterm"
                onKeyDownCapture={selected ? (event) => {
                  if (activeKeyRef.current !== tab.key || workspaceRef.current !== workspacePath) {
                    prefix.cancel();
                    return;
                  }
                  const runtime = runtimesRef.current.get(tab.key);
                  if (leader) prefix.keyDown(event, runtime?.term.textarea);
                  if (runtime && switchShellTab(event, tab, runtime)) return;
                  // WebKit may omit the native keyboard contextmenu. Handle
                  // both keys before xterm encodes Shift+F10 as shell input.
                  if (event.key !== (event.shiftKey ? 'F10' : 'ContextMenu') || event.defaultPrevented ||
                      event.isPropagationStopped() || event.altKey || event.ctrlKey || event.metaKey ||
                      event.nativeEvent.isComposing || event.keyCode === 229 ||
                      eventMatchesChords(event.nativeEvent, toggleChordsRef.current, mac) ||
                      !runtime || !focusedTerminalInput(runtime, event.target)) return;
                  openContextMenu(event, tab);
                } : undefined}
                onKeyUpCapture={prefix.keyUp}
                onFocusCapture={() => {
                  // A detached input can be reinserted and refocused without
                  // ever delivering blur. It needs a fresh gesture as well.
                  if (pasteGesture.current) actionRevision.current++;
                }}
                onBlurCapture={() => {
                  rawF6.current = null;
                  prefix.cancel();
                  if (!pendingPaste.current) actionRevision.current++;
                }}
                onPasteCapture={(event) => {
                  // xterm listens on both the textarea and its container.
                  // Capture first to prevent a native paste bypass or duplicate.
                  const suppressed = event.defaultPrevented;
                  event.preventDefault();
                  event.stopPropagation();
                  const gesture = pasteGesture.current;
                  pasteGesture.current = null;
                  const runtime = runtimesRef.current.get(tab.key);
                  if (suppressed || !runtime || menuValueRef.current || pasteBlockedRef.current ||
                      pendingPaste.current || activeKeyRef.current !== tab.key ||
                      !openRef.current || !visibleRef.current || !(event.target instanceof HTMLTextAreaElement) ||
                      !event.target.isConnected || !runtime.container.contains(event.target)) return;
                  // Native Edit > Paste may arrive without a preceding key.
                  // A keyboard paste also requires the exact launch and chat
                  // that received the chord, even after a focus round trip.
                  if (runtime.term.textarea || runtime.term.element || gesture) {
                    const field = focusedTerminalInput(runtime, event.target);
                    if (!field || !tab.id || tab.status !== 'running' ||
                        (gesture && (gesture.field.deref() !== field || gesture.owner !== ownerRef.current ||
                          (gesture.ctrlV && gesture.ctrlV !== windowsPaste.current) ||
                          gesture.launch !== runtime.launch || gesture.id !== tab.id ||
                          gesture.revision !== actionRevision.current))) return;
                  }
                  let text: string;
                  try {
                    text = event.clipboardData.getData('text/plain');
                  } catch {
                    setNotice('Could not read clipboard text.');
                    return;
                  }
                  void pasteFromClipboard(tab.key, text, gesture?.ctrlV);
                }}
                onCompositionStartCapture={prefix.cancel}
                ref={(element) => {
                  if (element !== null) {
                    containersRef.current.set(tab.key, element);
                    const runtime = retainProjects && runtimesRef.current.get(tab.key);
                    if (runtime && runtime.container.parentElement !== element) element.appendChild(runtime.container);
                  } else containersRef.current.delete(tab.key);
                }}
              />
              {tab.status === 'exited' && (
                <div className="terminal-overlay" role="status" data-testid="terminal-exit-overlay">
                  <div className="terminal-overlay-card">
                    <span className="terminal-overlay-text">{terminalExitMessage(tab)}</span>
                    <span className="terminal-overlay-actions">
                      <button
                        type="button"
                        className="button terminal-overlay-button"
                        data-testid="terminal-restart-button"
                        onClick={() => restartTab(tab.key)}
                      >
                        <RotateCcw size={12} strokeWidth={2} aria-hidden="true" />
                        Restart
                      </button>
                      <button
                        type="button"
                        className="button terminal-overlay-button"
                        data-testid="terminal-close-exited-button"
                        onClick={() => closeTab(tab.key)}
                      >
                        <X size={12} strokeWidth={2} aria-hidden="true" />
                        Close
                      </button>
                    </span>
                  </div>
                </div>
              )}
              {tab.status === 'error' && (
                <div
                  className="terminal-overlay is-error"
                  role="alert"
                  data-testid="terminal-error-overlay"
                >
                  <div className="terminal-overlay-card">
                    <span className="terminal-overlay-text terminal-overlay-error">
                      {tab.error ?? 'Could not start the terminal.'}
                    </span>
                    <span className="terminal-overlay-actions">
                      <button
                        type="button"
                        className="button terminal-overlay-button"
                        data-testid="terminal-retry-button"
                        onClick={() => restartTab(tab.key)}
                      >
                        <RotateCcw size={12} strokeWidth={2} aria-hidden="true" />
                        Retry
                      </button>
                      <button
                        type="button"
                        className="button terminal-overlay-button"
                        data-testid="terminal-close-error-button"
                        onClick={() => closeTab(tab.key)}
                      >
                        <X size={12} strokeWidth={2} aria-hidden="true" />
                        Close
                      </button>
                    </span>
                  </div>
                </div>
              )}
            </div>
          );
        })}
        {layout && split && (
          <TerminalDivider key={split.join('-')} layout={layout} preferred={ratio} change={setRatio} />
        )}
        {shown && !projectChanging && !tabs.length && !atLimit && !unavailable && recovery === 'idle' && (
          <div className="terminal-empty" role="status">
            <SquareTerminal size={15} strokeWidth={1.7} aria-hidden="true" />
            <span>Starting terminal…</span>
          </div>
        )}
      </div>
      {prefix.hint}
      {notice !== null && !prefix.hint && (
        <div className="terminal-notice" role="status" aria-live="polite" data-testid="terminal-notice">
          {notice}
        </div>
      )}
      {menu !== null && (
        <div
          ref={menuRef}
          tabIndex={-1}
          className="terminal-context-menu"
          role="menu"
          aria-label="Terminal actions"
          data-testid="terminal-context-menu"
          style={{ left: `${menu.x}px`, top: `${menu.y}px` }}
          onKeyDown={handleMenuKeyDown}
          onContextMenu={(event) => event.preventDefault()}
        >
          <button
            type="button"
            role="menuitem"
            className="terminal-menu-item"
            disabled={!menu.selection}
            title={blockedHint ?? (isWindowsPlatform() ? 'Ctrl+C copies and clears a selection. ' : '') +
              'Use Shift and the arrow keys to adjust a text selection.'}
            data-testid="terminal-menu-copy"
            onClick={() => handleMenuAction('copy')}
          >
            <Copy size={13} strokeWidth={1.8} aria-hidden="true" />
            <span className="terminal-menu-label">Copy</span>
            <kbd className="terminal-menu-shortcut">{copyHint}</kbd>
          </button>
          <button
            type="button"
            role="menuitem"
            className="terminal-menu-item"
            disabled={!menu.selection || !quoteTarget || menu.quoteTarget !== quoteTarget}
            data-testid="terminal-menu-quote"
            title={blockedHint ?? (!quoteTarget ? 'Return to a chat draft to quote terminal output'
              : menu.quoteTarget !== quoteTarget ? 'Reopen the menu to quote in this chat' : 'Quote selection into chat')}
            onClick={() => handleMenuAction('quote')}
          >
            <QuoteIcon size={13} strokeWidth={1.8} aria-hidden="true" />
            <span className="terminal-menu-label">{QUOTE_COPY.action}</span>
          </button>
          <button
            type="button"
            role="menuitem"
            className="terminal-menu-item"
            data-testid="terminal-menu-paste"
            onClick={() => handleMenuAction('paste')}
          >
            <ClipboardPaste size={13} strokeWidth={1.8} aria-hidden="true" />
            <span className="terminal-menu-label">Paste</span>
            <kbd className="terminal-menu-shortcut">{pasteHint}</kbd>
          </button>
          <button
            type="button"
            role="menuitem"
            className="terminal-menu-item"
            data-testid="terminal-menu-select-all"
            onClick={() => handleMenuAction('select-all')}
          >
            <TextSelect size={13} strokeWidth={1.8} aria-hidden="true" />
            <span className="terminal-menu-label">Select all</span>
          </button>
          <button
            type="button"
            role="menuitem"
            className="terminal-menu-item"
            data-testid="terminal-menu-find"
            onClick={() => handleMenuAction('find')}
          >
            <Search size={13} strokeWidth={1.8} aria-hidden="true" />
            <span className="terminal-menu-label">Find in terminal</span>
            {findHint && <kbd className="terminal-menu-shortcut">{findHint}</kbd>}
          </button>
          {(menu.previousPrompt || menu.nextPrompt) && ([-1, 1] as const).map((direction) => {
            const previous = direction === -1;
            const Icon = previous ? ChevronUp : ChevronDown;
            const name = previous ? 'previous-prompt' : 'next-prompt';
            const free = promptBindingFree(direction, map);
            return (
              <button key={name} type="button" role="menuitem" className="terminal-menu-item"
                data-testid={'terminal-menu-' + name} disabled={previous ? !menu.previousPrompt : !menu.nextPrompt}
                aria-keyshortcuts={free ? (mac ? 'Meta+' : 'Control+') + (previous ? 'ArrowUp' : 'ArrowDown') : undefined}
                onClick={() => handleMenuAction(name)}>
                <Icon size={13} strokeWidth={1.8} aria-hidden="true" />
                <span className="terminal-menu-label">{previous ? 'Previous prompt' : 'Next prompt'}</span>
                {free && <kbd className="terminal-menu-shortcut">{mac ? '⌘' : 'Ctrl+'}{previous ? '↑' : '↓'}</kbd>}
              </button>
            );
          })}
          <button
            type="button"
            role="menuitem"
            className="terminal-menu-item"
            ref={clearButton}
            disabled={!clearEnabled}
            title={clearEnabled ? undefined : 'Unavailable on the alternate screen'}
            data-testid="terminal-menu-clear"
            onClick={() => handleMenuAction('clear')}
          >
            <Eraser size={13} strokeWidth={1.8} aria-hidden="true" />
            <span className="terminal-menu-label">Clear</span>
          </button>
          <div className="terminal-menu-separator" role="separator" />
          <button
            type="button"
            role="menuitem"
            className="terminal-menu-item"
            data-testid="terminal-menu-new"
            disabled={tabs.length >= TERMINAL_MAX_TABS}
            onClick={() => handleMenuAction('new')}
          >
            <Plus size={13} strokeWidth={1.9} aria-hidden="true" />
            <span className="terminal-menu-label">New terminal</span>
            {newTabShortcut && <kbd className="terminal-menu-shortcut">{newTabShortcut}</kbd>}
          </button>
          <button
            type="button"
            role="menuitem"
            className="terminal-menu-item is-danger"
            data-testid="terminal-menu-close"
            onClick={() => handleMenuAction('close')}
          >
            <X size={13} strokeWidth={1.9} aria-hidden="true" />
            <span className="terminal-menu-label">Close terminal</span>
          </button>
        </div>
      )}
      {review && reviewCurrent && <OtherTerminalProjects rows={review.list.rows}
        dismiss={() => dismissReview(review, true)} close={slots => closeOtherTerminals(review, slots)} />}
      {pasteReview && <TerminalPasteDialog pending={pasteReview} answer={answerPaste} />}
    </section>
  );
}

export const TerminalPanel = memo(TerminalPanelImpl);
export default TerminalPanel;
