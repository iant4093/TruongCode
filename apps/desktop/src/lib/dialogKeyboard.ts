import { useEffect, useRef, type KeyboardEvent as ReactKeyboardEvent, type RefObject } from 'react';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { acceptsDialogKey, cycleDialogTab, guardDialogReturn } from './dialogTab';

function focusable(panel: HTMLElement | null): HTMLElement[] {
  if (!panel) return [];
  return Array.from(
    panel.querySelectorAll<HTMLElement>(
      'input:not([disabled]), textarea:not([disabled]), button:not([disabled]):not([role="radio"][tabindex="-1"]), select:not([disabled]), [href]',
    ),
  );
}

/**
 * Shared modal keyboard behaviour: Escape cancels, Tab stays inside the panel.
 * Exported so the T29 OpenCode import review/error modals share the exact same
 * focus-trap semantics as the add/edit and remove dialogs.
 */
export function useDialogKeyboard(
  panelRef: RefObject<HTMLDivElement | null>,
  options: { blocked: () => boolean; onCancel: () => void; cycleTab?: boolean },
) {
  const { cycleTab } = options;
  const blockedRef = useRef(options.blocked);
  blockedRef.current = options.blocked;
  const cancelRef = useRef(options.onCancel);
  cancelRef.current = options.onCancel;
  useEffect(() => {
    const mountedPanel = panelRef.current;
    const handleWindowKeydown = (event: KeyboardEvent) => {
      const panel = panelRef.current;
      if (!acceptsDialogKey(panel, event) || event.key === 'Enter') return;
      // This listener runs before the menu's document capture handler. Let
      // the menu dismiss and restore its field, including on Shift+Tab.
      const menu = getContextMenuRequest();
      if (menu) {
        if (event.key === 'Escape' && !event.repeat && menu.menuId === 'edit-context-menu' &&
            menu.anchor && panel.contains(menu.anchor)) guardDialogReturn(menu.anchor, 'Escape');
        return;
      }
      const target = event.target instanceof Element ? event.target : document.activeElement;
      const modal = target?.closest('[aria-modal="true"]');
      if (modal && !modal.contains(panel)) return;
      if (event.key === 'Escape') {
        if (!blockedRef.current()) {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat) cancelRef.current();
        }
        return;
      }
      if (event.key !== 'Tab') return;
      if (cycleTab) {
        cycleDialogTab(panel, event, { includeRegions: true });
        return;
      }
      const items = focusable(panel);
      if (items.length === 0) {
        event.preventDefault();
        panel.focus();
        return;
      }
      const first = items[0] as HTMLElement;
      const last = items[items.length - 1] as HTMLElement;
      const active = document.activeElement;
      const inside = panel.contains(active);
      if (event.shiftKey) {
        if (!inside || active === first) {
          event.preventDefault();
          last.focus();
        }
      } else if (!inside || active === last) {
        event.preventDefault();
        first.focus();
      }
    };
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => {
      window.removeEventListener('keydown', handleWindowKeydown, true);
      const menu = getContextMenuRequest();
      if (menu?.menuId === 'edit-context-menu' && menu.anchor && mountedPanel?.contains(menu.anchor)) hideContextMenu();
    };
  }, [panelRef, cycleTab]);
}

/** Ctrl/Command+Enter belongs to the active draft, except during IME confirmation. */
export function useEditorSaveKeys(blocked: boolean) {
  // Some WebViews omit isComposing on the key that confirms a candidate.
  const composing = useRef(false);
  return {
    onCompositionStart: () => { composing.current = true; },
    onCompositionEnd: () => { composing.current = false; },
    onBlur: () => { composing.current = false; },
    onKeyDown(event: ReactKeyboardEvent<HTMLFormElement>) {
      if (event.key !== 'Enter' || (!event.metaKey && !event.ctrlKey)) return;
      if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return;
      if (event.defaultPrevented) return;

      // Also prevent an implicit single-line submission on a rejected chord.
      event.preventDefault();
      event.stopPropagation();
      if (blocked || event.repeat || event.metaKey === event.ctrlKey || event.shiftKey ||
          event.altKey || event.getModifierState('AltGraph') || getContextMenuRequest()) return;
      const form = event.currentTarget;
      if (document.hidden || !form.contains(document.activeElement) ||
          form.closest('[inert], [hidden], [aria-hidden="true"]')) return;
      form.requestSubmit();
    },
  };
}
