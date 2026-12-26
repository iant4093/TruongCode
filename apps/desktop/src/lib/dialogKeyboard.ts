import { useEffect, useRef, type RefObject } from 'react';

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
  options: { blocked: () => boolean; onCancel: () => void },
) {
  const blockedRef = useRef(options.blocked);
  blockedRef.current = options.blocked;
  const cancelRef = useRef(options.onCancel);
  cancelRef.current = options.onCancel;
  useEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        if (!blockedRef.current()) {
          event.preventDefault();
          event.stopPropagation();
          cancelRef.current();
        }
        return;
      }
      if (event.key !== 'Tab') return;
      const items = focusable(panelRef.current);
      if (items.length === 0) {
        event.preventDefault();
        panelRef.current?.focus();
        return;
      }
      const first = items[0] as HTMLElement;
      const last = items[items.length - 1] as HTMLElement;
      const active = document.activeElement;
      const inside =
        panelRef.current !== null && active instanceof Node && panelRef.current.contains(active);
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
    return () => window.removeEventListener('keydown', handleWindowKeydown, true);
  }, [panelRef]);
}
