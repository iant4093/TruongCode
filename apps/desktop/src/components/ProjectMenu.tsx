// OpenCode-style recent-project menu with the T62 hybrid scope option. One
// fixed-position portal serves every project trigger (sidebar header, composer
// footer and the top-bar breadcrumb): `All projects` (show grouped sessions
// across every project without switching the active workspace), then
// workspaces discovered from session history with the active one marked, plus
// `Open folder…` for the existing workspace dialog.
//
// Keyboard: the menu focuses the checked scope row on open (All projects or
// the current project), ArrowUp/ArrowDown/Home/End move between rows,
// Enter/Space activates, Esc closes and returns focus to the trigger, Tab
// closes. Clicking outside or moving focus out also
// dismisses it. The portal lives on `document.body`, so the 208px sidebar can
// never clip it at the 940×640 minimum window.
import { ProjectIcon } from './ProjectIcon';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { Check, FolderOpen, Folders, GitBranch } from 'lucide-react';
import type { ProjectDto } from '../contract';
import type { ProjectNames } from '../lib/projectNames';
import { placePopover } from '../lib/popover';
import { projectMenuEntries, projectMenuMeta, type ProjectMenuEntry } from '../lib/projects';
import type { SidebarScope } from '../lib/sidebarProjects';

/** Shared id so every trigger can point `aria-controls` at the menu. */
export const PROJECT_MENU_ID = 'project-menu';

export function ProjectMenu({
  anchor,
  currentPath,
  projects,
  projectNames,
  locked,
  scope = 'current',
  onSelect,
  onSelectAll,
  onOpenFolder,
  onOpenWorktrees,
  onClose,
}: {
  /** Element the menu is positioned against (the trigger that opened it). */
  anchor: HTMLElement;
  currentPath: string;
  projects: readonly ProjectDto[];
  projectNames?: ProjectNames;
  /** True while a workspace switch/sync/update blocks switching projects. */
  locked: boolean;
  /** T62: which session scope is active (`All projects` vs the current project). */
  scope?: SidebarScope;
  onSelect: (path: string) => void;
  /** T62: show every project's sessions grouped; does not switch workspace. */
  onSelectAll?: () => void;
  onOpenFolder: () => void;
  /** T37: jump to Settings → Worktrees (create/open/remove Git worktrees). */
  onOpenWorktrees?: () => void;
  onClose: () => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const focusedItem = useRef<HTMLElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const callbacks = useRef({ onClose });
  callbacks.current.onClose = onClose;
  const [now] = useState(() => Date.now());
  const [position, setPosition] = useState<CSSProperties>({});
  const entries = useMemo(() => projectMenuEntries(projects, currentPath), [projects, currentPath]);
  // T62: the All-projects row sits at index 0 when present; project rows and
  // the trailing actions shift down by one for focus/arrow navigation.
  const allRow = onSelectAll !== undefined;
  const projectOffset = allRow ? 1 : 0;

  // Fixed positioning against the trigger rect, clamped inside the viewport
  // and flipped upward when the composer trigger has no room below.
  useLayoutEffect(() => {
    const place = () => {
      if (!anchor.isConnected) {
        callbacks.current.onClose();
        return;
      }
      const placement = placePopover(
        anchor.getBoundingClientRect(),
        { width: window.innerWidth, height: window.innerHeight },
        { minWidth: 300, preferredWidth: 390, maxHeight: 360, estimatedHeight: 380 },
      );
      setPosition({
        left: placement.left,
        width: placement.width,
        maxHeight: placement.maxHeight,
        ...(placement.side === 'up' ? { bottom: placement.bottom } : { top: placement.top }),
      });
    };
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [anchor]);

  // Focus the checked scope row when the menu opens: `All projects` while the
  // rail is showing all projects, otherwise the active project. Falls back to
  // the first enabled row, or the menu itself when everything is disabled.
  useEffect(() => {
    const currentIndex = entries.findIndex((entry) => entry.current);
    const checkedIndex =
      allRow && scope === 'all'
        ? 0
        : projectOffset + (currentIndex >= 0 ? currentIndex : 0);
    const target = itemRefs.current[checkedIndex] ?? itemRefs.current[0] ?? null;
    if (target && !target.disabled) {
      target.focus();
    } else {
      menuRef.current?.focus();
    }
    // Only on mount: the menu is mounted fresh for each open.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Reordering keyed rows can momentarily drop keyboard focus to the
  // document. A withdrawn project must never transfer Enter to a different
  // workspace, so park focus on the menu until the next navigation key.
  useLayoutEffect(() => {
    const item = focusedItem.current;
    if (!item || document.activeElement !== document.body) return;
    const target = item.isConnected && !item.matches(':disabled') ? item : menuRef.current;
    target?.focus();
  }, [entries, locked]);

  // Click-away, focus-out and Escape. Pointer-down on the trigger itself is
  // ignored so the trigger's own click handler can toggle the menu closed.
  useEffect(() => {
    const isInside = (target: EventTarget | null): boolean => {
      if (!(target instanceof Node)) return false;
      return Boolean(menuRef.current?.contains(target) || anchor.contains(target));
    };
    const onPointerDown = (event: PointerEvent) => {
      if (!isInside(event.target)) {
        callbacks.current.onClose();
      }
    };
    const onFocusIn = (event: FocusEvent) => {
      if (!isInside(event.target)) {
        callbacks.current.onClose();
      }
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
      callbacks.current.onClose();
      if (anchor.isConnected) {
        anchor.focus();
      }
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('focusin', onFocusIn, true);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [anchor]);

  const enabledItems = (): HTMLButtonElement[] =>
    itemRefs.current.filter(
      (item): item is HTMLButtonElement => item !== null && !item.disabled,
    );

  function handleMenuKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const items = enabledItems();
      if (items.length === 0) return;
      const active =
        document.activeElement instanceof HTMLButtonElement
          ? items.indexOf(document.activeElement)
          : -1;
      const step = event.key === 'ArrowDown' ? 1 : -1;
      const next = active < 0 ? 0 : (active + step + items.length) % items.length;
      items[next]?.focus();
      return;
    }
    if (event.key === 'Home' || event.key === 'End') {
      event.preventDefault();
      const items = enabledItems();
      const target = event.key === 'Home' ? items[0] : items[items.length - 1];
      target?.focus();
      return;
    }
    if (event.key === 'Tab') {
      event.preventDefault();
      callbacks.current.onClose();
      if (anchor.isConnected) {
        anchor.focus();
      }
    }
  }

  function choose(entry: ProjectMenuEntry) {
    if (locked) return;
    onSelect(entry.path);
  }

  return createPortal(
    <div
      ref={menuRef}
      id={PROJECT_MENU_ID}
      className="project-menu"
      role="menu"
      aria-label="Projects"
      tabIndex={-1}
      style={position}
      onFocus={(event) => { focusedItem.current = event.target; }}
      onKeyDown={handleMenuKeyDown}
    >
      {allRow && (
        <>
          <button
            ref={(node) => {
              itemRefs.current[0] = node;
            }}
            type="button"
            role="menuitemradio"
            aria-checked={scope === 'all'}
            className={`project-menu-item project-menu-all${scope === 'all' ? ' is-current' : ''}`}
            data-project-scope="all"
            title="Show sessions from every project, grouped — the active workspace stays open"
            disabled={locked}
            tabIndex={-1}
            onClick={() => {
              if (!locked) onSelectAll?.();
            }}
          >
            <span className="project-menu-item-icon" aria-hidden="true">
              <Folders size={15} strokeWidth={1.7} />
            </span>
            <span className="project-menu-item-copy">
              <span className="project-menu-name-row">
                <span className="project-menu-name">All projects</span>
                {scope === 'all' && <span className="project-menu-current">Showing</span>}
                <span className="project-menu-item-aside">
                  {scope === 'all' && <Check size={14} aria-hidden="true" />}
                </span>
              </span>
              <span className="project-menu-path">Grouped sessions from every project</span>
            </span>
          </button>
          <div className="project-menu-separator" role="separator" />
        </>
      )}
      <div className="project-menu-label" role="presentation">
        Recent projects
      </div>
      <div className="project-menu-list" role="group" aria-label="Recent projects">
        {entries.length === 0 ? (
          <p className="project-menu-empty">No recent projects yet.</p>
        ) : (
          entries.map((entry, index) => (
            <button
              key={entry.path}
              ref={(node) => {
                itemRefs.current[projectOffset + index] = node;
              }}
              type="button"
              role="menuitemradio"
              aria-checked={scope === 'current' && entry.current}
              className={`project-menu-item project-menu-project${entry.current ? ' is-current' : ''}`}
              data-project-path={entry.path}
              title={entry.path}
              disabled={locked}
              tabIndex={-1}
              onClick={() => choose(entry)}
            >
              <span className="project-menu-item-icon" aria-hidden="true">
                <ProjectIcon path={entry.path} size={15} />
              </span>
              <span className="project-menu-item-copy">
                <span className="project-menu-name-row">
                  <span className="project-menu-name">{projectNames?.get(entry.path) ?? entry.name}</span>
                  {entry.current && <span className="project-menu-current">Current</span>}
                  <span className="project-menu-item-aside">
                    <span className="project-menu-meta">{projectMenuMeta(entry, now)}</span>
                    {entry.current && <Check size={14} aria-hidden="true" />}
                  </span>
                </span>
                <span className="project-menu-path mono">{entry.path}</span>
              </span>
            </button>
          ))
        )}
      </div>
      <div className="project-menu-separator" role="separator" />
      <button
        ref={(node) => {
          itemRefs.current[projectOffset + entries.length] = node;
        }}
        type="button"
        role="menuitem"
        className="project-menu-item project-menu-open"
        disabled={locked}
        tabIndex={-1}
        onClick={() => {
          if (!locked) onOpenFolder();
        }}
      >
        <span className="project-menu-item-icon" aria-hidden="true">
          <FolderOpen size={15} strokeWidth={1.7} />
        </span>
        <span className="project-menu-item-copy">
          <span className="project-menu-name">Open folder…</span>
          <span className="project-menu-path">Choose another workspace on this machine</span>
        </span>
      </button>
      {onOpenWorktrees && (
        <button
          ref={(node) => {
            itemRefs.current[projectOffset + entries.length + 1] = node;
          }}
          type="button"
          role="menuitem"
          className="project-menu-item project-menu-worktrees"
          disabled={locked}
          tabIndex={-1}
          onClick={() => {
            if (!locked) onOpenWorktrees();
          }}
        >
          <span className="project-menu-item-icon" aria-hidden="true">
            <GitBranch size={15} strokeWidth={1.7} />
          </span>
          <span className="project-menu-item-copy">
            <span className="project-menu-name">Worktrees…</span>
            <span className="project-menu-path">Create, open or remove Git worktrees</span>
          </span>
        </button>
      )}
    </div>,
    document.body,
  );
}
