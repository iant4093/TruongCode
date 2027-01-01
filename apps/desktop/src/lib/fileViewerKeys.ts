import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { getContextMenuRequest } from '../components/ContextMenu';
import { handleFileTabKey, type FileTabControls } from '../components/FileTabsBar';
import { fileTabFocus, type FileTabs } from './fileTabs';
import type { SourceJumpHistory, SourceLocator, SourceStep } from './sourceJumpHistory';
import { ownsDiagramKey } from './mermaidView';

export interface ExpandedVideo {
  surface: HTMLElement;
  close: () => void;
}

export type SourceEscape = (event: KeyboardEvent) => boolean;

interface ViewerKeys {
  panel: RefObject<HTMLDivElement | null>;
  onClose: () => void;
  tabs?: FileTabControls;
  lookup?: { session: string; open: boolean; watch?: number; poll: number; current: () => boolean };
  suspended?: boolean;
  fullscreen?: boolean;
  expandedVideo?: RefObject<ExpandedVideo | null>;
  exitFullscreen?: () => void;
  handleFind?: (event: KeyboardEvent) => boolean;
  sourceEscape?: RefObject<SourceEscape | null>;
  cancelSourceStep?: () => boolean;
}

export type VisitSource = (step: SourceStep, current: () => boolean) => Promise<void>;

/** Keep the initiating button focused during a read. A later interaction
 * wins even when the original source and tab come back before it resolves. */
export function useSourceTravel({
  panel, history, files, read, visit, blocked, current,
}: {
  panel: ViewerKeys['panel'];
  history?: SourceJumpHistory;
  files?: FileTabs;
  read?: SourceLocator;
  visit?: VisitSource;
  blocked: boolean;
  current: () => boolean;
}) {
  const active = useRef<AbortController | null>(null);
  const [pending, setPending] = useState<SourceStep>();
  function cancel() {
    if (!active.current) return false;
    active.current.abort();
    return true;
  }
  useLayoutEffect(() => () => { active.current?.abort(); }, [history, files, read, blocked]);
  const ready = !!visit && history && files && read && history.atCurrentRead(files, read);
  function start(direction: -1 | 1, button: HTMLButtonElement) {
    if (!ready || !history || !files || !read || !visit || blocked || active.current ||
        !panel.current?.contains(button) || !document.hasFocus() || !current()) return;
    button.focus({ preventScroll: true });
    const owns = () => document.hasFocus() && !!fileTabFocus(button, panel.current) && current();
    if (!owns()) return;
    const step = history.begin(files, direction, read);
    if (!step) return;
    const controller = new AbortController();
    const { signal } = controller;
    active.current = controller;
    setPending(step);
    signal.addEventListener('abort', () => {
      history.cancel(step);
      active.current = null;
      setPending(undefined);
    }, { once: true });
    button.addEventListener('blur', cancel, { signal });
    window.addEventListener('blur', cancel, { signal });
    document.addEventListener('visibilitychange', cancel, { signal });
    const controls = button.closest('.file-viewer-locations') ?? button;
    window.addEventListener('pointerdown', event => {
      if (event.target instanceof Node && !controls.contains(event.target)) cancel();
    }, { signal, capture: true });
    void visit(step, () => !signal.aborted && owns()).finally(() => controller.abort());
  }
  return {
    previous: ready && history.destination(files, -1),
    next: ready && history.destination(files, 1),
    pending, blocked, start, cancel,
  };
}

// Only an automatic refresh can remove the active lookup without an
// explicit destination. Remember the exact tab while the lookup owns focus.
function useLookupReturn({ lookup, panel, tabs, suspended }: ViewerKeys) {
  const held = useRef<{
    tab: HTMLElement; region: HTMLElement; files: FileTabControls['tabs'];
    session: string; watch?: number; poll: number;
  } | null>(null);
  const open = !!lookup?.open && !suspended;
  useLayoutEffect(() => {
    const scope = panel.current;
    const files = tabs?.tabs;
    const tab = scope?.querySelector<HTMLElement>('.file-tabs [aria-selected=true]');
    const previous = held.current;
    const release = () => { held.current = null; };
    release();
    if (!scope || !files || !tab || !lookup || suspended) return;
    if (!open) {
      if (previous && !previous.region.isConnected && previous.tab === tab && previous.files === files &&
          previous.session === lookup.session && (previous.watch !== lookup.watch || previous.poll !== lookup.poll) &&
          document.activeElement === document.body && document.hasFocus() && !document.hidden &&
          !tab.closest('[hidden],[inert],[aria-hidden="true"]') && !tab.matches(':disabled') &&
          !getContextMenuRequest() && lookup.current() && tabs.shortcutsCurrent?.() !== false &&
          !Array.from(document.querySelectorAll('[aria-modal="true"],dialog[open],[role="menu"]')).some(d => !d.contains(tab))) {
        tab.focus({ preventScroll: true });
      }
      return;
    }
    const remember = () => {
      const region = document.activeElement?.closest<HTMLElement>('.file-outline');
      held.current = region && scope.contains(region)
        ? { tab, region, files, session: lookup.session, watch: lookup.watch, poll: lookup.poll } : null;
    };
    const pointer = (event: PointerEvent) => {
      if (event.target instanceof Node && !held.current?.region.contains(event.target)) release();
    };
    const left = () => {
      const entry = held.current;
      queueMicrotask(() => {
        if (entry && held.current === entry && entry.region.isConnected && !entry.region.contains(document.activeElement)) release();
      });
    };
    remember();
    window.addEventListener('focusin', remember, true);
    window.addEventListener('focusout', left, true);
    window.addEventListener('pointerdown', pointer, true);
    window.addEventListener('blur', release);
    return () => {
      window.removeEventListener('focusin', remember, true);
      window.removeEventListener('focusout', left, true);
      window.removeEventListener('pointerdown', pointer, true);
      window.removeEventListener('blur', release);
    };
  }, [open, panel]);
}

/** Keep file navigation and the focus trap live during the first import,
 * including when Quick Open or a native request takes priority. */
export function useFileViewerKeys(options: ViewerKeys) {
  useLookupReturn(options);
  const controlsRef = useRef(options);
  useLayoutEffect(() => { controlsRef.current = options; });
  useLayoutEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const current = controlsRef.current;
      if (current.suspended || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (ownsDiagramKey(current.panel.current, event)) return;
      // The T32 Open-in overflow uses the shared T27 context menu: while that
      // menu is open it owns Escape/Tab/arrows and restores focus itself.
      if (getContextMenuRequest() !== null) return;
      // The source comment is inside this modal. Give the focused field
      // one Escape to dismiss a path list and a plain Tab to accept a row.
      if (!current.fullscreen && !current.expandedVideo?.current &&
          !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
          event.target instanceof HTMLTextAreaElement && event.target === document.activeElement &&
          event.target.closest('[data-source-editor]') && current.panel.current?.contains(event.target) &&
          (event.key === 'Escape' && event.target.dataset.commentFiles ||
            event.key === 'Tab' && event.target.dataset.commentFiles === 'ready')) return;
      const entry = current.expandedVideo?.current;
      const video = entry?.surface.isConnected && current.panel.current?.contains(entry.surface) ? entry : null;
      if (!current.fullscreen && !video) {
        if (current.tabs && handleFileTabKey(event, current.tabs, current.panel.current)) return;
        if (current.handleFind?.(event)) return;
      }
      if (event.key === 'Escape') {
        if (!video && !current.fullscreen && !event.repeat && current.cancelSourceStep?.()) {
          event.preventDefault();
          event.stopPropagation();
          return;
        }
        const cancelComment = current.panel.current?.querySelector<HTMLButtonElement>('[data-source-cancel]');
        if (!event.repeat && !video && !current.fullscreen && !cancelComment &&
            current.sourceEscape?.current?.(event)) return;
        event.preventDefault();
        event.stopPropagation();
        if (event.repeat) return;
        if (video) return video.close();
        // T113: the fullscreen image overlay is the topmost layer; Esc closes
        // only that overlay and restores focus to the expand button. A second
        // Esc closes the FileViewer as before.
        if (current.fullscreen) {
          current.exitFullscreen?.();
          return;
        }
        if (cancelComment) cancelComment.click();
        else current.onClose();
        return;
      }
      if (event.key !== 'Tab') return;
      // T113: while the image is fullscreen (a portal outside the panel), Tab
      // is trapped inside the fullscreen dialog instead of the panel behind it.
      const scope = video?.surface ?? (current.fullscreen
        ? document.querySelector<HTMLElement>('[data-image-fullscreen]')
        : current.panel.current);
      if (!scope) return;
      const focusables = Array.from(
        scope.querySelectorAll<HTMLElement>(
          'button:not([disabled]):not([tabindex="-1"]), a[href], input:not([disabled]), textarea:not([disabled]), [tabindex="0"]',
        ),
      ).filter((element) => {
        if (element.offsetParent === null || element.tabIndex < 0 || element.matches(':disabled') ||
            element.closest('[hidden],[inert],[aria-hidden="true"]')) return false;
        if (element.tagName === 'A' && element.closest('[data-markdown-preview]') &&
            element.closest('[data-md-mermaid]')) return false;
        return getComputedStyle(element).visibility === 'visible';
      });
      if (focusables.length === 0) {
        event.preventDefault();
        return;
      }
      const first = focusables[0]!;
      const last = focusables[focusables.length - 1]!;
      const active = document.activeElement;
      // WebKit can omit buttons from the native Tab order. Bridge one
      // adjacent stop at the tab strip or toolbar and leave the source,
      // editor, lookup and media controls to their own keyboard handlers.
      if (!video && !current.fullscreen && !event.ctrlKey && !event.metaKey && !event.altKey &&
          !event.getModifierState('AltGraph') && active instanceof HTMLElement && event.target === active &&
          document.hasFocus() && fileTabFocus(active, scope) && current.tabs?.shortcutsCurrent?.() !== false) {
        const index = focusables.indexOf(active);
        const next = focusables[index + (event.shiftKey ? -1 : 1)];
        const header = (node: HTMLElement) => node.closest('.file-tabs-bar, .file-viewer-head')?.parentElement === scope;
        if (index >= 0 && next && (header(active) || header(next))) {
          next.focus();
          if (document.activeElement === next) {
            event.preventDefault();
            event.stopPropagation();
            return;
          }
        }
      }
      if (event.shiftKey) {
        if (active === first || !scope.contains(active)) {
          event.preventDefault();
          last.focus();
        }
      } else if (active === last || !scope.contains(active)) {
        event.preventDefault();
        first.focus();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, []);
}
