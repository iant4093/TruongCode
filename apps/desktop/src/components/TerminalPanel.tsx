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
// the user visits Home/Search/Settings (the panel is just hidden). Switching
// workspace closes every terminal and (when the panel is open) opens a fresh
// shell in the new workspace. Closing the last tab closes the panel.
//
// Keyboard ownership: while focus is inside `.terminal-panel`, the app-level
// keymap is suspended (see `lib/terminal.ts` + `App.handleKeydown`) except
// ⌘J/Ctrl+J. Copy/paste chords are handled here explicitly (⌘C/⌘V on macOS;
// Ctrl+Shift+C/V elsewhere), and the terminal's own right-click menu provides
// Copy / Quote / Paste / Select All / Clear / New terminal / Close terminal.
// T49: Quote captures the live xterm selection (`term.getSelection()`) into
// the composer's shared quote cards (App `handleAddQuote`), clears the xterm
// selection, and hands focus to the composer; existing Copy/Paste/menu/keyboard
// ownership is unchanged.
// T96: the panel receives the terminal shell + font-size preferences. The
// chosen shell is used for new tabs only (open tabs keep their running shell;
// restarting an exited tab starts a fresh shell with the current preference).
// Font-size changes apply live to every mounted xterm (`options.fontSize` →
// `fit()` → xterm `onResize` → `terminal_resize`), preserving the scroll
// position of scrolled-up views where possible.

import {
  memo,
  useCallback,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { WebLinksAddon } from '@xterm/addon-web-links';
import {
  ChevronDown,
  ClipboardPaste,
  Copy,
  Eraser,
  Plus,
  Quote as QuoteIcon,
  RotateCcw,
  SquareTerminal,
  TextSelect,
  X,
} from 'lucide-react';
import '@xterm/xterm/css/xterm.css';

import {
  closeAllTerminals,
  closeTerminal,
  listenTerminalExit,
  listenTerminalOutput,
  openTerminal,
  resizeTerminal,
  writeTerminal,
  type TerminalExitEvent,
  type TerminalInfo,
  type TerminalOutputEvent,
} from '../contract';
import { copyToClipboard, readClipboardText } from '../lib/clipboard';
import { eventMatchesChords } from '../lib/keymap';
import { QUOTE_COPY, terminalQuoteDraft, type QuoteDraft } from '../lib/messageQuotes';
import { openExternalUrl } from '../lib/tauri';
import { currentResolvedScheme, currentThemePreset, terminalThemeFor } from '../lib/themes';
import {
  TERMINAL_FONT_SIZE_DEFAULT,
  clampTerminalFontSize,
  effectiveTerminalShell,
  normalizeTerminalShell,
  type TerminalShellId,
} from '../lib/terminalSettings';
import { useTerminalShells } from '../lib/useTerminalShells';
import {
  TERMINAL_DEFAULT_HEIGHT,
  TERMINAL_MAX_TABS,
  TERMINAL_SCROLLBACK,
  applyTerminalExit,
  applyTerminalFailure,
  applyTerminalInfo,
  clampTerminalHeight,
  createTerminalTab,
  decodeTerminalBase64,
  isTerminalCopyShortcut,
  isTerminalPasteShortcut,
  loadTerminalHeight,
  nextActiveKeyAfterClose,
  nextTerminalTabKey,
  saveTerminalHeight,
  terminalErrorMessage,
  terminalExitMessage,
  terminalTabTitle,
  terminalTabTooltip,
  type TerminalTab,
} from '../lib/terminal';

export interface TerminalPanelProps {
  /** Panel visible state owned by App (⌘J / composer button / palette). */
  open: boolean;
  /** True only on the workbench view (Home/Search/Settings hide the panel). */
  visible: boolean;
  /** Active workspace root; changing it closes all terminals (no wrong cwd). */
  workspacePath: string;
  /** Platform shortcut hint for tooltips (`⌘J` / `Ctrl+J`), '' when unbound. */
  shortcut: string;
  /**
   * T39 effective canonical chords for the editable terminal-toggle action.
   * xterm must let these reach App's global keydown handler instead of typing
   * them into the shell; defaults to the historical Mod+J when omitted.
   */
  toggleChords?: readonly string[];
  /** Hide the panel without closing its shells (X / Hide button). */
  onClosePanel: () => void;
  /** T96: curated shell for new tabs (`default` = `$SHELL`). */
  terminalShell?: TerminalShellId;
  /** T96: xterm font size in px (11–20, default 13). */
  terminalFontSize?: number;
  /**
   * T49: add the selected terminal output to the composer's quote cards (App's
   * shared `handleAddQuote`). The menu's Quote item is enabled only with a
   * selection; quoting clears the xterm selection and App focuses the composer.
   */
  onQuote?: (draft: QuoteDraft) => void;
}

interface TerminalRuntime {
  term: Terminal;
  fit: FitAddon;
  container: HTMLDivElement;
  /** Input typed before `terminal_open` resolved, flushed once the id exists. */
  pendingInput: string[];
}

interface TerminalMenuState {
  x: number;
  y: number;
  key: number;
  hasSelection: boolean;
}

type TerminalMenuAction = 'copy' | 'quote' | 'paste' | 'select-all' | 'clear' | 'new' | 'close';

function isMacPlatform(): boolean {
  if (typeof navigator === 'undefined') return false;
  return /Mac/i.test(`${navigator.platform ?? ''} ${navigator.userAgent ?? ''}`);
}

function pasteShortcutLabel(isMac: boolean): string {
  return isMac ? '⌘V' : 'Ctrl+Shift+V';
}

/** Effective monospace stack (`--font-mono`, driven by Settings → code font). */
function currentMonoFont(): string {
  if (typeof document === 'undefined' || typeof window === 'undefined') {
    return 'ui-monospace, SFMono-Regular, Consolas, monospace';
  }
  try {
    const value = window
      .getComputedStyle(document.documentElement)
      .getPropertyValue('--font-mono')
      .trim();
    if (value.length > 0) return value;
  } catch {
    // Fall through to the default stack.
  }
  return 'ui-monospace, SFMono-Regular, Consolas, monospace';
}

function terminalOptions(fontSize: number = TERMINAL_FONT_SIZE_DEFAULT) {
  return {
    allowProposedApi: false,
    cursorBlink: true,
    cursorStyle: 'bar' as const,
    fontFamily: currentMonoFont(),
    fontSize,
    lineHeight: 1.2,
    macOptionIsMeta: true,
    minimumContrastRatio: 1,
    rightClickSelectsWord: false,
    scrollback: TERMINAL_SCROLLBACK,
    theme: terminalThemeFor(currentResolvedScheme(), currentThemePreset()),
  };
}

const DEFAULT_TOGGLE_CHORDS: readonly string[] = ['Mod+J'];

function TerminalPanelImpl({
  open,
  visible,
  workspacePath,
  shortcut,
  toggleChords = DEFAULT_TOGGLE_CHORDS,
  onClosePanel,
  onQuote,
  terminalShell = 'default',
  terminalFontSize = TERMINAL_FONT_SIZE_DEFAULT,
}: TerminalPanelProps) {
  const [tabs, setTabs] = useState<TerminalTab[]>([]);
  const [activeKey, setActiveKeyState] = useState<number | null>(null);
  const [height, setHeight] = useState<number>(() => loadTerminalHeight());
  const [windowHeight, setWindowHeight] = useState<number>(() =>
    typeof window !== 'undefined' ? window.innerHeight : 900,
  );
  const [menu, setMenuState] = useState<TerminalMenuState | null>(null);
  const [notice, setNoticeState] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);

  // T96: resolve availability-aware effective shell for new tabs + live font.
  const {
    shells: terminalShells,
    loading: shellListLoading,
    retry: retryShellList,
  } = useTerminalShells();
  const fontSize = clampTerminalFontSize(terminalFontSize);
  const preferredShell = normalizeTerminalShell(terminalShell);
  const effectiveShell = effectiveTerminalShell(preferredShell, terminalShells);
  const effectiveShellRef = useRef<TerminalShellId>(effectiveShell);
  effectiveShellRef.current = effectiveShell;
  const fontSizeRef = useRef(fontSize);
  fontSizeRef.current = fontSize;

  // Mutable mirrors so event handlers / async callbacks always see live state
  // without re-subscribing listeners on every React render.
  const tabsRef = useRef<TerminalTab[]>([]);
  const activeKeyRef = useRef<number | null>(null);
  const openRef = useRef(open);
  const visibleRef = useRef(visible);
  const workspaceRef = useRef(workspacePath);
  const toggleChordsRef = useRef<readonly string[]>(toggleChords);
  toggleChordsRef.current = toggleChords;
  const mountedRef = useRef(true);
  const startingRef = useRef<Set<number>>(new Set());
  const suppressCreateRef = useRef(false);
  const nativePasteFallbackRef = useRef(false);
  const menuValueRef = useRef<TerminalMenuState | null>(null);
  const noticeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const latestHeightRef = useRef(height);

  const runtimesRef = useRef<Map<number, TerminalRuntime>>(new Map());
  const containersRef = useRef<Map<number, HTMLDivElement>>(new Map());
  const panesRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  openRef.current = open;
  visibleRef.current = visible;

  // --- stable state helpers ------------------------------------------------

  const updateTabs = useCallback((updater: (current: TerminalTab[]) => TerminalTab[]) => {
    const next = updater(tabsRef.current);
    tabsRef.current = next;
    setTabs(next);
  }, []);

  const setActiveKey = useCallback((key: number | null) => {
    activeKeyRef.current = key;
    setActiveKeyState(key);
  }, []);

  const setMenu = useCallback((next: TerminalMenuState | null) => {
    menuValueRef.current = next;
    setMenuState(next);
  }, []);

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
    if (!openRef.current || !visibleRef.current) return;
    const runtime = runtimesRef.current.get(key);
    if (!runtime) return;
    try {
      runtime.term.focus();
    } catch {
      // Focus can fail transiently while a pane is being hidden.
    }
  }, []);

  const fitActive = useCallback(() => {
    if (!openRef.current || !visibleRef.current) return;
    const key = activeKeyRef.current;
    if (key !== null) fitRuntime(key);
  }, [fitRuntime]);

  // --- terminal data / resize / exit --------------------------------------

  const handleTerminalData = useCallback((key: number, data: string) => {
    const tab = tabsRef.current.find((candidate) => candidate.key === key);
    if (tab === undefined) return;
    if (tab.status === 'exited' || tab.status === 'error') return;
    if (tab.id === null) {
      const runtime = runtimesRef.current.get(key);
      runtime?.pendingInput.push(data);
      return;
    }
    void writeTerminal(tab.id, data).catch(() => undefined);
  }, []);

  const pasteFromClipboard = useCallback(
    async (key: number) => {
      const runtime = runtimesRef.current.get(key);
      if (!runtime) return;
      focusRuntime(key);
      try {
        const text = await readClipboardText();
        if (text === null) throw new Error('Clipboard read is unavailable');
        if (text.length > 0 && runtimesRef.current.has(key)) runtime.term.paste(text);
      } catch {
        // Async clipboard read was denied/unavailable. The next paste chord is
        // passed through to the WebView's native paste event (xterm handles
        // `paste`), which is the fallback in a restricted WKWebView.
        nativePasteFallbackRef.current = true;
        setNotice(
          `Clipboard access is blocked here — press ${pasteShortcutLabel(isMacPlatform())} again to paste.`,
        );
      }
    },
    [focusRuntime, setNotice],
  );

  const mountRuntime = useCallback(
    (key: number, container: HTMLDivElement) => {
      if (runtimesRef.current.has(key)) return;
      const term = new Terminal(terminalOptions(fontSizeRef.current));
      const fit = new FitAddon();
      term.loadAddon(fit);
      term.loadAddon(
        new WebLinksAddon((event: MouseEvent, uri: string) => {
          event.preventDefault();
          void openExternalUrl(uri).catch(() => undefined);
        }),
      );
      term.open(container);
      const runtime: TerminalRuntime = { term, fit, container, pendingInput: [] };
      runtimesRef.current.set(key, runtime);

      term.onData((data) => {
        handleTerminalData(key, data);
      });
      term.onResize(({ cols, rows }) => {
        const tab = tabsRef.current.find((candidate) => candidate.key === key);
        if (tab?.id && tab.status === 'running') {
          void resizeTerminal(tab.id, cols, rows).catch(() => undefined);
        }
      });
      term.attachCustomKeyEventHandler((event) => {
        if (event.type !== 'keydown') return true;
        // The effective panel toggle (T39 editable; default Mod+J) must reach
        // the app-level keydown handler and must not be typed into the shell.
        const mac = isMacPlatform();
        if (eventMatchesChords(event, toggleChordsRef.current, mac)) return false;
        if (isTerminalCopyShortcut(event, mac)) {
          const selection = term.getSelection();
          if (selection.length > 0) {
            event.preventDefault();
            void copyToClipboard(selection).then((copied) => {
              if (!copied) setNotice('Could not copy the terminal selection.');
            });
          }
          return false;
        }
        if (isTerminalPasteShortcut(event, mac)) {
          if (nativePasteFallbackRef.current) {
            nativePasteFallbackRef.current = false;
            return true; // let the native paste event reach xterm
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
    [fitRuntime, handleTerminalData, pasteFromClipboard, setNotice],
  );

  const startTab = useCallback(
    async (key: number) => {
      if (startingRef.current.has(key)) return;
      const runtime = runtimesRef.current.get(key);
      if (!runtime) return;
      startingRef.current.add(key);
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
          info = await openTerminal(cols, rows, null, effectiveShellRef.current);
        } catch (reason) {
          if (mountedRef.current && runtimesRef.current.has(key)) {
            updateTabs((current) =>
              applyTerminalFailure(current, key, terminalErrorMessage(reason)),
            );
          }
          return;
        }
        if (!mountedRef.current || !runtimesRef.current.has(key)) {
          // Tab closed while the shell was starting: never leave an orphan.
          void closeTerminal(info.id).catch(() => undefined);
          return;
        }
        updateTabs((current) =>
          current.map((tab) => (tab.key === key ? applyTerminalInfo(tab, info) : tab)),
        );
        const pending = runtime.pendingInput.splice(0);
        for (const chunk of pending) {
          void writeTerminal(info.id, chunk).catch(() => undefined);
        }
        if (activeKeyRef.current === key && openRef.current && visibleRef.current) {
          requestAnimationFrame(() => {
            fitRuntime(key);
            focusRuntime(key);
          });
        }
      } finally {
        startingRef.current.delete(key);
      }
    },
    [fitRuntime, focusRuntime, updateTabs],
  );

  const createTab = useCallback(() => {
    const current = tabsRef.current;
    if (current.length >= TERMINAL_MAX_TABS) {
      setNotice(`Maximum of ${TERMINAL_MAX_TABS} terminals — close one first.`);
      return;
    }
    const key = nextTerminalTabKey(current);
    updateTabs((previous) => [...previous, createTerminalTab(key, workspaceRef.current)]);
    setActiveKey(key);
    setMenu(null);
  }, [setActiveKey, setMenu, setNotice, updateTabs]);

  const activateTab = useCallback(
    (key: number) => {
      setMenu(null);
      if (activeKeyRef.current === key) {
        focusRuntime(key);
        return;
      }
      setActiveKey(key);
      requestAnimationFrame(() => {
        fitRuntime(key);
        focusRuntime(key);
      });
    },
    [fitRuntime, focusRuntime, setActiveKey, setMenu],
  );

  const closeTab = useCallback(
    (key: number) => {
      const current = tabsRef.current;
      const tab = current.find((candidate) => candidate.key === key);
      if (tab === undefined) return;
      const neighbour = nextActiveKeyAfterClose(current, key);
      const runtime = runtimesRef.current.get(key);
      runtimesRef.current.delete(key);
      containersRef.current.delete(key);
      if (runtime) {
        try {
          runtime.term.dispose();
        } catch {
          // Already disposed.
        }
      }
      if (tab.id !== null) void closeTerminal(tab.id).catch(() => undefined);
      updateTabs((previous) => previous.filter((candidate) => candidate.key !== key));
      setMenu(null);
      if (activeKeyRef.current === key) {
        setActiveKey(neighbour);
      }
      if (current.length <= 1) {
        // Closing the last terminal closes the panel (the shells are all gone).
        suppressCreateRef.current = true;
        onClosePanel();
        return;
      }
      if (neighbour !== null) {
        requestAnimationFrame(() => {
          fitRuntime(neighbour);
          focusRuntime(neighbour);
        });
      }
    },
    [fitRuntime, focusRuntime, onClosePanel, setActiveKey, setMenu, updateTabs],
  );

  const restartTab = useCallback(
    (key: number) => {
      const runtime = runtimesRef.current.get(key);
      if (!runtime) return;
      runtime.pendingInput.length = 0;
      try {
        runtime.term.reset();
      } catch {
        // A fresh shell still works even if reset failed.
      }
      updateTabs((current) =>
        current.map((tab) =>
          tab.key === key ? createTerminalTab(key, workspaceRef.current || tab.cwd) : tab,
        ),
      );
      setMenu(null);
      void startTab(key);
    },
    [setMenu, startTab, updateTabs],
  );

  // --- right-click menu ----------------------------------------------------

  const closeMenu = useCallback(
    (restoreFocus: boolean) => {
      const current = menuValueRef.current;
      setMenu(null);
      if (!restoreFocus) return;
      const key = current?.key ?? activeKeyRef.current;
      if (key !== null) requestAnimationFrame(() => focusRuntime(key));
    },
    [focusRuntime, setMenu],
  );

  const openContextMenu = useCallback(
    (event: ReactMouseEvent, key: number) => {
      event.preventDefault();
      event.stopPropagation();
      const runtime = runtimesRef.current.get(key);
      const hasSelection = runtime?.term.hasSelection() ?? false;
      const width = 208;
      const height = 300;
      const viewportWidth = typeof window !== 'undefined' ? window.innerWidth : 1024;
      const viewportHeight = typeof window !== 'undefined' ? window.innerHeight : 768;
      // Keyboard-invoked contextmenu (Shift+F10) reports 0,0: anchor near the
      // focused pane instead so the menu opens on screen.
      let anchorX = event.clientX;
      let anchorY = event.clientY;
      if (anchorX === 0 && anchorY === 0 && event.currentTarget instanceof HTMLElement) {
        const rect = event.currentTarget.getBoundingClientRect();
        anchorX = Math.round(rect.left + 16);
        anchorY = Math.round(rect.top + 16);
      }
      const x = Math.max(8, Math.min(anchorX, viewportWidth - width - 8));
      const y = Math.max(8, Math.min(anchorY, viewportHeight - height - 8));
      setMenu({ x, y, key, hasSelection });
    },
    [setMenu],
  );

  const handleMenuAction = useCallback(
    (action: TerminalMenuAction) => {
      const current = menuValueRef.current;
      if (current === null) return;
      const runtime = runtimesRef.current.get(current.key);
      setMenu(null);
      switch (action) {
        case 'copy': {
          const selection = runtime?.term.getSelection() ?? '';
          if (selection.length > 0) {
            void copyToClipboard(selection).then((copied) => {
              if (!copied) setNotice('Could not copy the terminal selection.');
            });
          }
          focusRuntime(current.key);
          return;
        }
        case 'quote': {
          const draft = terminalQuoteDraft(runtime?.term.getSelection() ?? '');
          if (draft !== null && onQuote !== undefined) {
            // App's shared quote handler adds the card (cap/dedupe/limit) and
            // focuses the composer for terminal/review sources; do not steal
            // focus back into xterm here.
            onQuote(draft);
          } else {
            focusRuntime(current.key);
          }
          runtime?.term.clearSelection();
          return;
        }
        case 'paste':
          void pasteFromClipboard(current.key);
          return;
        case 'select-all':
          runtime?.term.selectAll();
          focusRuntime(current.key);
          return;
        case 'clear':
          runtime?.term.clear();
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
    [closeTab, createTab, focusRuntime, onQuote, pasteFromClipboard, setMenu, setNotice],
  );

  const handleMenuKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLDivElement>) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        closeMenu(true);
        return;
      }
      if (event.key === 'Tab') {
        // The menu is a transient popup: Tab closes it and returns to the terminal.
        event.preventDefault();
        event.stopPropagation();
        closeMenu(true);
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
    let stopOutput: (() => void) | null = null;
    let stopExit: (() => void) | null = null;
    const onOutput = (event: TerminalOutputEvent) => {
      const tab = tabsRef.current.find((candidate) => candidate.id === event.id);
      if (tab === undefined) return;
      const runtime = runtimesRef.current.get(tab.key);
      if (!runtime) return;
      const bytes = decodeTerminalBase64(event.data_base64);
      if (bytes.length > 0) runtime.term.write(bytes);
    };
    const onExit = (event: TerminalExitEvent) => {
      const exitedKey = tabsRef.current.find((tab) => tab.id === event.id)?.key;
      updateTabs((current) => applyTerminalExit(current, event));
      if (exitedKey !== undefined && menuValueRef.current?.key === exitedKey) setMenu(null);
    };
    void listenTerminalOutput(onOutput)
      .then((stop) => {
        if (disposed) stop();
        else stopOutput = stop;
      })
      .catch(() => undefined);
    void listenTerminalExit(onExit)
      .then((stop) => {
        if (disposed) stop();
        else stopExit = stop;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      stopOutput?.();
      stopExit?.();
    };
  }, [setMenu, updateTabs]);

  // Mount xterm.js instances for new tabs and start their PTYs.
  useEffect(() => {
    if (!visible) return;
    for (const tab of tabs) {
      if (runtimesRef.current.has(tab.key)) continue;
      const container = containersRef.current.get(tab.key);
      if (!container) continue;
      mountRuntime(tab.key, container);
      void startTab(tab.key);
    }
  }, [tabs, visible, mountRuntime, startTab]);

  // Lazily create the first terminal when the panel opens on an empty list.
  useEffect(() => {
    if (!open) {
      suppressCreateRef.current = false;
      return;
    }
    if (!visible || workspacePath.trim().length === 0) return;
    if (suppressCreateRef.current) return;
    if (tabsRef.current.length > 0) return;
    // T96: a non-default shell waits for the availability list so a stale or
    // unavailable preference falls back to Default before spawning. The
    // default shell (`$SHELL`) never waits — existing T28 behaviour is intact.
    if (preferredShell !== 'default' && shellListLoading) return;
    createTab();
  }, [open, visible, workspacePath, tabs.length, createTab, preferredShell, shellListLoading]);

  // T96: refresh shell availability whenever the panel becomes visible again.
  // Settings → Terminal has its own shell-list load; a Retry there (or a
  // transient failure at boot) must not leave this panel stuck on the fallback
  // Default for new tabs. The initial fetch from `useTerminalShells` covers
  // the first mount; only false → true visibility transitions retry here.
  const panelShown = open && visible;
  const wasPanelShownRef = useRef(panelShown);
  useEffect(() => {
    if (panelShown && !wasPanelShownRef.current) retryShellList();
    wasPanelShownRef.current = panelShown;
  }, [panelShown, retryShellList]);

  // Workspace switch: every shell belonged to the old workspace. Close all of
  // them (including in-flight starts), clear tabs, and let the create effect
  // open a fresh terminal in the new workspace when the panel is open.
  useEffect(() => {
    if (workspaceRef.current === workspacePath) return;
    workspaceRef.current = workspacePath;
    for (const runtime of runtimesRef.current.values()) {
      try {
        runtime.term.dispose();
      } catch {
        // Already disposed.
      }
    }
    runtimesRef.current.clear();
    containersRef.current.clear();
    startingRef.current.clear();
    updateTabs(() => []);
    setActiveKey(null);
    setMenu(null);
    void closeAllTerminals().catch(() => undefined);
  }, [workspacePath, setActiveKey, setMenu, updateTabs]);

  // Fit + focus when the panel opens, becomes visible, or switches tabs.
  useEffect(() => {
    if (!open || !visible) return;
    const frame = requestAnimationFrame(() => {
      const key = activeKeyRef.current;
      if (key === null) return;
      fitRuntime(key);
      focusRuntime(key);
    });
    return () => cancelAnimationFrame(frame);
  }, [open, visible, activeKey, tabs.length, fitRuntime, focusRuntime]);

  // Keep xterm sized with the pane (window resize, panel drag, tab switches).
  useEffect(() => {
    const element = panesRef.current;
    if (element === null || typeof ResizeObserver === 'undefined') return undefined;
    let frame = 0;
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => fitActive());
    });
    observer.observe(element);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
    };
  }, [fitActive, tabs.length, visible]);

  // Track viewport height so the persisted panel height is clamped on resize.
  useEffect(() => {
    const onResize = () => {
      setWindowHeight(window.innerHeight);
      requestAnimationFrame(() => fitActive());
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [fitActive]);

  // Sync xterm theme + code font with the app's live appearance settings
  // (`data-resolved-scheme` covers System→Light OS switches, `data-theme-preset`
  // covers curated presets (T40); `style` covers Settings → code font changes).
  useEffect(() => {
    const root = document.documentElement;
    const applyAppearance = () => {
      const theme = terminalThemeFor(currentResolvedScheme(), currentThemePreset());
      const fontFamily = currentMonoFont();
      for (const runtime of runtimesRef.current.values()) {
        runtime.term.options.theme = theme;
        runtime.term.options.fontFamily = fontFamily;
      }
      requestAnimationFrame(() => fitActive());
    };
    const observer = new MutationObserver(applyAppearance);
    observer.observe(root, { attributes: true, attributeFilter: ['data-resolved-scheme', 'data-theme-preset', 'style'] });
    return () => observer.disconnect();
  }, [fitActive]);

  // T96: apply the terminal font size live to every mounted xterm. Setting
  // `options.fontSize` reflows rows; `fit()` recalculates cols/rows and
  // xterm's `onResize` handler sends the new size to the PTY. Scrolled-up
  // views keep their anchor line where the buffer still allows it.
  const appliedFontSizeRef = useRef(fontSize);
  useEffect(() => {
    if (appliedFontSizeRef.current === fontSize) return;
    appliedFontSizeRef.current = fontSize;
    const saved = Array.from(runtimesRef.current.entries()).map(([key, runtime]) => {
      const buffer = runtime.term.buffer?.active;
      const viewportY = buffer?.viewportY ?? 0;
      const atBottom = buffer === undefined || viewportY >= buffer.baseY;
      try {
        runtime.term.options.fontSize = fontSize;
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
  }, [fontSize, fitActive]);

  // Context menu: focus first item, close on outside pointer/window blur.
  useEffect(() => {
    if (menu === null) return undefined;
    const frame = requestAnimationFrame(() => {
      const first = menuRef.current?.querySelector<HTMLButtonElement>(
        '[role="menuitem"]:not(:disabled)',
      );
      first?.focus();
    });
    const onPointerDown = (event: PointerEvent) => {
      if (menuRef.current !== null && event.target instanceof Node && menuRef.current.contains(event.target)) {
        return;
      }
      setMenu(null);
      const key = activeKeyRef.current;
      if (key !== null) requestAnimationFrame(() => focusRuntime(key));
    };
    const onWindowBlur = () => setMenu(null);
    // Capture Escape even before the first item receives focus (right-click
    // leaves focus on xterm's textarea for a frame): the menu must always be
    // the first thing Escape closes, never the shell's ESC.
    const onWindowKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      closeMenu(true);
    };
    const timer = window.setTimeout(() => {
      window.addEventListener('pointerdown', onPointerDown, true);
      window.addEventListener('blur', onWindowBlur);
    }, 0);
    window.addEventListener('keydown', onWindowKeyDown, true);
    return () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('blur', onWindowBlur);
      window.removeEventListener('keydown', onWindowKeyDown, true);
    };
  }, [menu, closeMenu, focusRuntime, setMenu]);

  // Cleanup on unmount: never leave shells behind when the app shell goes away.
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      for (const runtime of runtimesRef.current.values()) {
        try {
          runtime.term.dispose();
        } catch {
          // Already disposed.
        }
      }
      runtimesRef.current.clear();
      containersRef.current.clear();
      const hadTerminals = tabsRef.current.length > 0;
      tabsRef.current = [];
      if (hadTerminals) void closeAllTerminals().catch(() => undefined);
    };
  }, []);

  useEffect(
    () => () => {
      if (noticeTimerRef.current !== null) clearTimeout(noticeTimerRef.current);
    },
    [],
  );

  // --- height drag ---------------------------------------------------------

  const effectiveHeight = clampTerminalHeight(height, windowHeight);
  latestHeightRef.current = effectiveHeight;

  const beginResize = useCallback(
    (event: ReactPointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) return;
      event.preventDefault();
      const startY = event.clientY;
      const startHeight = latestHeightRef.current;
      const previousUserSelect = document.body.style.userSelect;
      document.body.style.userSelect = 'none';
      setDragging(true);
      const onMove = (move: PointerEvent) => {
        const next = clampTerminalHeight(
          startHeight + (startY - move.clientY),
          window.innerHeight,
        );
        latestHeightRef.current = next;
        setHeight(next);
      };
      const onEnd = () => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onEnd);
        window.removeEventListener('pointercancel', onEnd);
        document.body.style.userSelect = previousUserSelect;
        setDragging(false);
        saveTerminalHeight(latestHeightRef.current);
        requestAnimationFrame(() => fitActive());
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onEnd);
      window.addEventListener('pointercancel', onEnd);
    },
    [fitActive],
  );

  const handleResizeKeyDown = useCallback((event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
    event.preventDefault();
    event.stopPropagation();
    const next = clampTerminalHeight(
      latestHeightRef.current + (event.key === 'ArrowUp' ? 24 : -24),
      window.innerHeight,
    );
    latestHeightRef.current = next;
    setHeight(next);
    saveTerminalHeight(next);
    requestAnimationFrame(() => fitActive());
  }, [fitActive]);

  const resetHeight = useCallback(() => {
    const next = clampTerminalHeight(TERMINAL_DEFAULT_HEIGHT, window.innerHeight);
    latestHeightRef.current = next;
    setHeight(next);
    saveTerminalHeight(next);
    requestAnimationFrame(() => fitActive());
  }, [fitActive]);

  const handleTabKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLButtonElement>, key: number) => {
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
      const current = tabsRef.current;
      const index = current.findIndex((tab) => tab.key === key);
      if (index < 0) return;
      event.preventDefault();
      event.stopPropagation();
      const nextIndex =
        (index + (event.key === 'ArrowRight' ? 1 : -1) + current.length) % current.length;
      const next = current[nextIndex];
      if (next !== undefined) activateTab(next.key);
    },
    [activateTab],
  );

  const shown = open && visible;
  const mac = isMacPlatform();
  const copyHint = mac ? '⌘C' : 'Ctrl+Shift+C';
  const pasteHint = pasteShortcutLabel(mac);
  const visibleTabs = tabs;

  return (
    <section
      ref={(element) => {
        // Used only for styling hooks; keeps the section queryable in tests.
        if (element !== null) element.dataset.terminalOpen = open ? 'true' : 'false';
      }}
      className={`terminal-panel${shown ? '' : ' is-hidden'}${dragging ? ' is-resizing' : ''}`}
      style={
        {
          ...(shown ? { height: `${effectiveHeight}px` } : {}),
          '--terminal-font-size': `${fontSize}px`,
        } as CSSProperties
      }
      aria-label="Terminal"
      aria-hidden={!shown}
      data-testid="terminal-panel"
      data-terminal-state={shown ? 'open' : 'closed'}
    >
      <div
        className="terminal-resize-handle"
        role="separator"
        aria-orientation="horizontal"
        aria-label="Resize terminal panel"
        aria-valuemin={140}
        aria-valuemax={Math.max(140, Math.floor(windowHeight * 0.6))}
        aria-valuenow={effectiveHeight}
        tabIndex={0}
        title="Drag to resize terminal · double-click to reset"
        data-testid="terminal-resize-handle"
        onPointerDown={beginResize}
        onDoubleClick={resetHeight}
        onKeyDown={handleResizeKeyDown}
      />
      <div className="terminal-tabstrip">
        <div className="terminal-tabs" role="tablist" aria-label="Terminals">
          {visibleTabs.map((tab) => {
            const selected = tab.key === activeKey;
            return (
              <div
                key={tab.key}
                className={`terminal-tab${selected ? ' is-active' : ''}${
                  tab.status === 'exited' ? ' is-exited' : ''
                }${tab.status === 'error' ? ' is-error' : ''}`}
                data-testid="terminal-tab"
                data-terminal-key={tab.key}
                data-status={tab.status}
                data-active={selected ? 'true' : 'false'}
              >
                <button
                  type="button"
                  role="tab"
                  id={`terminal-tab-${tab.key}`}
                  aria-selected={selected}
                  aria-controls={`terminal-pane-${tab.key}`}
                  className="terminal-tab-main"
                  title={terminalTabTooltip(tab)}
                  tabIndex={selected ? 0 : -1}
                  onClick={() => activateTab(tab.key)}
                  onKeyDown={(event) => handleTabKeyDown(event, tab.key)}
                >
                  <SquareTerminal size={13} strokeWidth={1.8} aria-hidden="true" />
                  <span className="terminal-tab-title">{terminalTabTitle(tab)}</span>
                  {tab.status === 'exited' && (
                    <span className="terminal-tab-dot is-exited" aria-label="exited" />
                  )}
                  {tab.status === 'error' && (
                    <span className="terminal-tab-dot is-error" aria-label="failed" />
                  )}
                </button>
                <button
                  type="button"
                  className="terminal-tab-close"
                  aria-label={`Close ${terminalTabTitle(tab)}`}
                  title="Close terminal"
                  data-testid="terminal-tab-close"
                  onClick={(event) => {
                    event.stopPropagation();
                    closeTab(tab.key);
                  }}
                >
                  <X size={12} strokeWidth={2} aria-hidden="true" />
                </button>
              </div>
            );
          })}
          <button
            type="button"
            className="terminal-new-tab"
            aria-label="New terminal"
            title="New terminal"
            disabled={tabs.length >= TERMINAL_MAX_TABS}
            data-testid="terminal-new-tab"
            onClick={() => createTab()}
          >
            <Plus size={14} strokeWidth={2} aria-hidden="true" />
          </button>
        </div>
        <div className="terminal-panel-actions">
          <button
            type="button"
            className="terminal-panel-action"
            aria-label="Hide terminal"
            title={shortcut.length > 0 ? `Hide terminal · ${shortcut}` : 'Hide terminal'}
            data-testid="terminal-hide-button"
            onClick={onClosePanel}
          >
            <ChevronDown size={15} strokeWidth={1.9} aria-hidden="true" />
          </button>
        </div>
      </div>
      <div
        ref={panesRef}
        className="terminal-panes"
        onContextMenu={(event) => event.preventDefault()}
      >
        {tabs.map((tab) => {
          const selected = tab.key === activeKey;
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
              aria-hidden={!selected}
              onContextMenu={(event) => openContextMenu(event, tab.key)}
              onMouseDown={(event) => {
                if (event.button === 0 && (event.target as HTMLElement).closest('.terminal-overlay') === null) {
                  // Clicking anywhere in the terminal (padding, scrollbar,
                  // xterm viewport) should put keyboard focus into the shell.
                  requestAnimationFrame(() => focusRuntime(tab.key));
                }
              }}
            >
              <div
                className="terminal-xterm"
                data-testid="terminal-xterm"
                ref={(element) => {
                  if (element !== null) containersRef.current.set(tab.key, element);
                  else containersRef.current.delete(tab.key);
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
        {tabs.length === 0 && (
          <div className="terminal-empty" role="status">
            <SquareTerminal size={15} strokeWidth={1.7} aria-hidden="true" />
            <span>Starting terminal…</span>
          </div>
        )}
      </div>
      {notice !== null && (
        <div className="terminal-notice" role="status" aria-live="polite" data-testid="terminal-notice">
          {notice}
        </div>
      )}
      {menu !== null && (
        <div
          ref={menuRef}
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
            disabled={!menu.hasSelection}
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
            disabled={!menu.hasSelection || onQuote === undefined}
            data-testid="terminal-menu-quote"
            title="Quote selection into chat"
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
    </section>
  );
}

export const TerminalPanel = memo(TerminalPanelImpl);
export default TerminalPanel;
