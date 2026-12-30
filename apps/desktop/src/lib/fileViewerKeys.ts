import { useLayoutEffect, useRef, type RefObject } from 'react';
import { getContextMenuRequest } from '../components/ContextMenu';
import { handleFileTabKey, type FileTabControls } from '../components/FileTabsBar';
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
  suspended?: boolean;
  fullscreen?: boolean;
  expandedVideo?: RefObject<ExpandedVideo | null>;
  exitFullscreen?: () => void;
  handleFind?: (event: KeyboardEvent) => boolean;
  sourceEscape?: RefObject<SourceEscape | null>;
}

/** Keep file navigation and the focus trap live during the first import,
 * including when Quick Open or a native request takes priority. */
export function useFileViewerKeys(options: ViewerKeys) {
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
        if (element.offsetParent === null) return false;
        if (element.tagName !== 'A' || !element.closest('[data-markdown-preview]')) return true;
        return element.tabIndex >= 0 && !element.closest('[hidden],[inert],[aria-hidden="true"],[data-md-mermaid]');
      });
      if (focusables.length === 0) {
        event.preventDefault();
        return;
      }
      const first = focusables[0]!;
      const last = focusables[focusables.length - 1]!;
      const active = document.activeElement;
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
