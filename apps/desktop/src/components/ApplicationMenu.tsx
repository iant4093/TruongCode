import { createContext, useContext, useLayoutEffect, useRef } from 'react';
import { Cpu, FolderOpen, Home, Menu, Plus, Search, SearchCode, Settings } from 'lucide-react';
import type { ShortcutHints } from '../lib/view';
import { listenForMenuKeys } from '../lib/menuBar';
import {
  getContextMenuRequest, hideContextMenu, showContextMenu, useActiveContextMenu,
  type ContextMenuSection,
} from './ContextMenu';

const id = 'application-menu';

interface Controls {
  owner: number;
  view: string;
  f10: boolean;
  disabled: boolean;
  current: () => boolean;
  shortcuts: ShortcutHints;
  modelBlocked?: string;
  onCommands: (origin: HTMLElement) => void;
  onProject: (origin: HTMLElement) => void;
  onModel: (origin: HTMLElement) => void;
  onNew: () => void;
  onSearch: () => void;
  onHome: () => void;
  onSettings: () => void;
}

// The side, rail and top layouts are mutually exclusive. Keep the shortcut
// listener with the visible button and outside the memoized session list.
export const ApplicationMenu = createContext<Controls | null>(null);

export function ApplicationMenuButton() {
  const controls = useContext(ApplicationMenu);
  return controls && <Trigger {...controls} />;
}

function Trigger(controls: Controls) {
  const { owner, view, disabled, f10 } = controls;
  const button = useRef<HTMLButtonElement>(null);
  const latest = useRef(controls);
  useLayoutEffect(() => { latest.current = controls; });
  const open = useActiveContextMenu()?.menuId === id;

  function available() {
    if (!button.current?.isConnected || button.current.closest('[inert]') || !latest.current.current()) return false;
    const menu = getContextMenuRequest();
    if (menu && menu.menuId !== id) return false;
    return !document.querySelector(
      '[aria-modal="true"], [role="menu"]:not(#application-menu), .dropdown-menu, .composer-popup, ' +
      '.prompt-history, .terminal-leader, .dictation-status, .shortcut-row.is-recording, ' +
      '.shortcut-filter-capture[aria-pressed="true"], [data-review-comment-input], [data-review-comment-confirm]',
    );
  }

  function toggle(remote: boolean) {
    const anchor = button.current;
    if (!anchor || !available()) return;
    const menu = getContextMenuRequest();
    if (menu?.menuId === id) {
      hideContextMenu();
      if (remote) menu.restoreFocus?.();
      else anchor.focus({ preventScroll: true });
      return;
    }
    const active = document.activeElement;
    const origin = remote && active instanceof HTMLElement && active !== document.body ? active : anchor;
    const config = latest.current;
    const hints = config.shortcuts;
    const sections: ContextMenuSection[] = [
      { id: 'chat', items: [
        { id: 'commands', label: 'Command palette', icon: SearchCode, shortcut: hints.palette,
          onSelect: () => config.onCommands(origin) },
        { id: 'new', label: 'New session', icon: Plus, shortcut: hints.newSession, onSelect: config.onNew },
        { id: 'model', label: 'Choose model', icon: Cpu, shortcut: hints.modelPicker,
          enabled: !config.modelBlocked, description: config.modelBlocked, onSelect: () => config.onModel(origin) },
      ] },
      { id: 'navigation', items: [
        { id: 'project', label: 'Open project…', icon: FolderOpen, shortcut: hints.openProject,
          onSelect: () => config.onProject(origin) },
        { id: 'search', label: 'Search sessions', icon: Search, shortcut: hints.search, onSelect: config.onSearch },
        { id: 'home', label: 'Home', icon: Home, shortcut: hints.home, onSelect: config.onHome },
        { id: 'settings', label: 'Settings', icon: Settings, shortcut: hints.settings, onSelect: config.onSettings },
      ] },
    ];
    const rect = anchor.getBoundingClientRect();
    showContextMenu({
      x: Math.round(rect.left), y: Math.round(rect.bottom), anchor,
      label: 'Application menu', menuId: id, applicationMenu: true,
      width: 252,
      sections: sections.map((section) => ({
        ...section, items: section.items.map((item) => ({
          ...item, onSelect: () => anchor.isConnected && config.current() ? item.onSelect() : undefined,
        })),
      })),
      restoreFocus: () => {
        if (!anchor.isConnected || !config.current()) return;
        if (origin.isConnected && !origin.closest('[hidden], [inert], [aria-hidden="true"]')) {
          origin.focus({ preventScroll: true });
        }
        if (document.activeElement !== origin) anchor.focus({ preventScroll: true });
      },
    });
  }

  useLayoutEffect(() => {
    const anchor = button.current;
    const stop = disabled ? null : listenForMenuKeys(f10, available, () => toggle(true));
    return () => {
      stop?.();
      if (anchor && getContextMenuRequest()?.anchor === anchor) hideContextMenu();
    };
  }, [owner, view, disabled, f10]);

  return (
    <button ref={button} type="button" className="icon-button application-menu-button"
      disabled={disabled} aria-label="Application menu" title={f10 ? 'Application menu (Left Alt or F10)' : 'Application menu (Left Alt)'}
      aria-keyshortcuts={f10 ? 'Alt F10' : 'Alt'} aria-haspopup="menu" aria-expanded={open}
      aria-controls={open ? id : undefined}
      onClick={() => toggle(false)}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowDown' || event.altKey || event.shiftKey || event.ctrlKey ||
            event.metaKey || event.nativeEvent.isComposing) return;
        event.preventDefault();
        if (!open && !event.repeat) toggle(false);
      }}>
      <Menu size={16} aria-hidden="true" />
    </button>
  );
}
