import type { KeyboardEvent, MouseEvent, ReactNode } from 'react';
import { Check, ChevronDown, ChevronRight, FolderPlus, MoreHorizontal } from 'lucide-react';
import { pointFromElement } from '../lib/fieldEdit';
import type { ContextMenuPoint } from '../lib/contextMenu';
import type { SidebarSessionRow } from '../lib/sidebarProjects';
import {
  sectionBlocks, type SectionSurface, type SectionTarget, type TabSection, type TabSelection,
} from '../lib/tabSections';
import type { SessionPreviewTab } from './SessionTabPreview';

export interface TabSectionControls {
  sections: TabSection[];
  selection: TabSelection | null;
  owners: ReadonlyMap<string, SectionTarget>;
  isMac: boolean;
  blocked: boolean;
  groupKey: boolean;
  select: (target: SectionTarget, surface: SectionSurface, order: string[], range: boolean) => void;
  clear: () => void;
  organize: (selection: TabSelection, anchor: HTMLElement) => void;
  toggle: (section: TabSection, surface: SectionSurface) => void;
  menu: (section: TabSection, surface: SectionSurface, anchor: HTMLElement, at: ContextMenuPoint) => void;
}

type RowControls = TabSectionControls & { selectedIds: ReadonlySet<string> | null };

/** Index once per surface. Recent rows can render in many projects and
 * folders, and the underlying selection retains its original range order. */
export function indexSectionControls(
  controls: TabSectionControls | undefined, surface: SectionSurface,
): RowControls | undefined {
  if (!controls) return;
  const selectedIds = controls.selection?.surface === surface ? new Set(controls.selection.ids) : null;
  return { ...controls, selectedIds };
}

export function GroupSelected({ controls, surface }: {
  controls?: TabSectionControls; surface: SectionSurface;
}) {
  const picked = controls?.selection;
  if (!controls || !picked || picked.surface !== surface) return null;
  const title = 'Organize ' + picked.ids.length + ' selected ' + (picked.ids.length === 1 ? 'chat' : 'chats');
  const shortcut = controls.isMac ? '⌘G' : 'Ctrl+G';
  return <button type="button" className="button button-quiet section-organize"
    disabled={controls.blocked} aria-label={title}
    title={controls.groupKey ? title + ' · ' + shortcut : title}
    onClick={(e) => controls.organize(picked, e.currentTarget)}>
    <FolderPlus size={14} aria-hidden="true" /> {picked.ids.length} selected
  </button>;
}

function SectionHeader({ section, controls, surface, count, attention }: {
  section: TabSection;
  controls: TabSectionControls;
  surface: SectionSurface;
  count: number;
  attention: boolean;
}) {
  const folded = surface === 'recent' ? section.recentFolded : section.folded;
  const Icon = folded ? ChevronRight : ChevronDown;
  const label = (folded ? 'Expand' : 'Collapse') + ' section ' + section.name;
  const menu = (anchor: HTMLElement, point = pointFromElement(anchor)) => {
    controls.menu(section, surface, anchor, point);
  };
  return <div className={'tab-section-heading is-' + surface} data-section-id={section.id}
    onContextMenu={(e) => {
      e.preventDefault();
      e.stopPropagation();
      menu(e.currentTarget.querySelector('button')!, { x: e.clientX, y: e.clientY });
    }}
    onKeyDown={(e) => {
      if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
        e.preventDefault();
        e.stopPropagation();
        menu(e.target as HTMLElement);
      }
    }}>
    <button type="button" className="tab-section-toggle" aria-label={label}
      title={label + ' · ' + count + (attention ? ' · Unread' : '')} aria-expanded={!folded}
      disabled={controls.blocked} onClick={() => controls.toggle(section, surface)}>
      <Icon size={13} aria-hidden="true" /><bdi>{section.name}</bdi>
      {attention && <span className="tab-unread-dot" aria-label="Unread" />}
      <span className="tab-section-count">{count}</span>
    </button>
    <button type="button" className="icon-button tab-section-menu" disabled={controls.blocked}
      aria-haspopup="menu" title={'Section actions for ' + section.name}
      aria-label={'Section actions for ' + section.name} onClick={(e) => menu(e.currentTarget)}>
      <MoreHorizontal size={13} aria-hidden="true" />
    </button>
  </div>;
}

export interface SectionRowProps {
  attributes: {
    'data-section-member'?: string;
    'data-section-selectable'?: SectionSurface;
    'data-section-selected'?: boolean;
    'aria-description'?: string;
  };
  mark: ReactNode;
  handle: (e: MouseEvent<HTMLElement> | KeyboardEvent<HTMLElement>) => boolean;
}

const selectedMark = <Check className="tab-section-check" size={12} aria-hidden="true" />;

function interaction(
  controls: RowControls | undefined, surface: SectionSurface, target: SectionTarget | null,
  order: string[], section: TabSection | null,
): SectionRowProps {
  const selection = controls?.selection;
  const current = !!target && selection?.workspace === target.workspace && selection.surface === surface;
  const selected = current && controls?.selectedIds?.has(target.sessionId);
  return {
    attributes: {
      'data-section-member': section?.id,
      'data-section-selectable': target ? surface : undefined,
      'data-section-selected': selected || undefined,
      'aria-description': selected ? 'Selected for section actions' :
        section ? 'Section ' + section.name : undefined,
    },
    mark: selected && selectedMark,
    handle: (e) => {
      if (!controls || e.defaultPrevented) return false;
      const toggle = controls.isMac ? e.metaKey : e.ctrlKey;
      const key = 'key' in e ? e.key : null;
      if ('key' in e && (e.nativeEvent.isComposing || e.keyCode === 229 ||
          e.currentTarget !== e.target || document.querySelector('[role="menu"], [aria-modal="true"], .composer-popup'))) {
        return true;
      }
      if (key === 'Escape' && selection) {
        e.preventDefault();
        e.stopPropagation();
        controls.clear();
        return true;
      }
      if (key === null && !toggle && !e.shiftKey) {
        if (selection) controls.clear();
        return false;
      }
      if (key?.toLowerCase() === 'g' && toggle && !e.altKey && !e.shiftKey &&
          controls.groupKey && current && selection && document.activeElement === e.currentTarget) {
        e.preventDefault();
        e.stopPropagation();
        if (!controls.blocked && 'repeat' in e && !e.repeat) {
          controls.organize(selection, e.currentTarget);
        }
        return true;
      }
      if ((key && key !== ' ' && key !== 'Enter') || (!toggle && !e.shiftKey) || e.altKey) return false;
      // A modified click on an ineligible tab must not open another chat.
      e.preventDefault();
      e.stopPropagation();
      if (controls.blocked || !target || ('repeat' in e && e.repeat)) return true;
      e.currentTarget.focus({ preventScroll: true });
      controls.select(target, surface, order, e.shiftKey);
      return true;
    },
  };
}

function sectionRows<T>(
  rows: readonly T[], controls: RowControls | undefined, surface: SectionSurface,
  target: (row: T) => SectionTarget | null, child: (row: T) => boolean,
  keep: (row: T) => boolean, unread: (row: T) => boolean,
  render: (row: T, props: SectionRowProps) => ReactNode,
) {
  // The ungrouped list needs a single range order, without a temporary
  // one-element block and a repeated ownership lookup for every row.
  const blocks = controls?.sections.length
    ? sectionBlocks(rows, controls.sections, target)
    : [{ section: null, rows }];
  const visible = blocks.map(({ section, rows: members }) => {
    if (!section || !(surface === 'tabs' ? section.folded : section.recentFolded)) return members;
    // Keep the active and running conversations reachable. In Recent, keep
    // their tree intact even if only a child is currently displayed.
    if (surface === 'tabs') return members.filter(keep);
    const required = new Set(members.filter(keep).map((row) => target(row)?.sessionId));
    return members.filter((row) => required.has(target(row)?.sessionId));
  });
  const orders = new Map<string, string[]>();
  for (const group of visible) {
    for (const row of group) {
      const owner = target(row);
      if (!owner || child(row)) continue;
      const ids = orders.get(owner.workspace) ?? [];
      ids.push(owner.sessionId);
      orders.set(owner.workspace, ids);
    }
  }
  const result: ReactNode[] = [];
  blocks.forEach(({ section, rows: members }, i) => {
    if (section && controls) {
      result.push(<SectionHeader key={'section:' + section.id} section={section} surface={surface}
        controls={controls} attention={members.some(unread)}
        count={members.filter((row) => !child(row)).length} />);
    }
    for (const row of visible[i]!) {
      const owner = child(row) ? null : target(row);
      result.push(render(row, interaction(controls, surface, owner, orders.get(owner?.workspace ?? '') ?? [], section)));
    }
  });
  return result;
}

export function sectionTabs(
  tabs: readonly SessionPreviewTab[], controls: TabSectionControls | undefined,
  render: (tab: SessionPreviewTab, props: SectionRowProps) => ReactNode,
) {
  return sectionRows(tabs, indexSectionControls(controls, 'tabs'), 'tabs',
    (tab) => controls?.owners.get(tab.sessionId) ?? null, () => false,
    (tab) => tab.active || !!tab.busy, (tab) => !!tab.unread, render);
}

export function sectionRecent(
  rows: readonly SidebarSessionRow[], controls: RowControls | undefined,
  keep: (row: SidebarSessionRow) => boolean, unread: (row: SidebarSessionRow) => boolean,
  render: (row: SidebarSessionRow, props: SectionRowProps) => ReactNode,
) {
  return sectionRows(rows, controls, 'recent', (row) => {
    const root = row.rootId === undefined ? row.session.parent_id ?? row.session.id : row.rootId;
    if (!root) return null;
    const owner = controls?.owners.get(root);
    return owner?.workspace === row.workspacePath ? owner : null;
  }, (row) => row.isChild, keep, unread, render);
}
