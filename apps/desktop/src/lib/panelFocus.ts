export type Panel = 'dock' | 'terminal';

export interface PanelOrigin {
  owner: string;
  target?: WeakRef<HTMLElement>;
}

// The application shell reuses some controls between chats. A connected
// node alone cannot establish ownership, and retaining the removed subtree
// would also keep its old draft alive.
export function panelOrigin(owner: string, target: Element | null): PanelOrigin {
  if (!(target instanceof HTMLElement) || !target.isConnected ||
      target.matches('body, html') ||
      target.closest('.workspace-dock, .terminal-panel, [role="menu"], [role="dialog"]')) return { owner };
  return { owner, target: new WeakRef(target) };
}

/** Relinquish focus only when hiding its current owner. Clicking into an
 * editor then closing an unrelated panel must leave that editor alone. */
export function releasePanelFocus(panel: Panel): boolean {
  const active = document.activeElement;
  if (!active || active === document.body || active === document.documentElement) return true;
  if (active.closest('.palette-panel, #workspace-header-menu')) return true;
  if (!(active instanceof HTMLElement) ||
      !active.closest(panel === 'dock' ? '.workspace-dock' : '.terminal-panel')) return false;
  active.blur();
  return true;
}

export function panelTarget(origin: PanelOrigin | undefined) {
  const target = origin?.target?.deref();
  return target?.isConnected && !target.closest('[hidden], [aria-hidden="true"], [inert], :disabled')
    ? target : null;
}
