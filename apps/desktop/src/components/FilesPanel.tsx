// T32 workspace Files tree, hosted as the **Files** tab of the T72 unified
// Workspace dock (it used to be an independent left drawer). The bounded,
// `.gitignore`-aware listing supports optional Git markers on listed files,
// expand/collapse directories, open files in the T17 read-only viewer, refresh,
// active-file highlight, roving-focus keyboard navigation (↑/↓/←/→/Home/End/
// Enter/Space), inline loading/error/empty/truncated states and the right-click
// Open / Open in editor / Reveal menu. The dock owns the single header, close
// control and width; this panel only adds a quiet workspace toolbar.
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type {
  KeyboardEvent as ReactKeyboardEvent,
  MouseEvent as ReactMouseEvent,
  RefObject,
  SyntheticEvent,
} from 'react';
import {
  ChevronRight,
  Eye,
  FileText,
  Folder,
  FolderOpen,
  GitBranch,
  GitCompareArrows,
  Loader2,
  RefreshCw,
  SquareTerminal,
} from 'lucide-react';
import type { FilesReviewTarget, OpenInEditor, WorkspaceDirectoryQuery, WorkspaceFileMatch, WorkspaceTreeListing } from '../contract';
import { useWorkspaceDirectory } from '../lib/workspaceFileSearch';
import { visibleWorkspacePath } from '../lib/visiblePath';
import { filePathMenu, filePaths, matchesFileLabel } from '../lib/filePathCopy';
import { listedTreeTarget, omittedTreeQuery, verifiedTreePage, type TreeNavigation } from '../lib/fileNavigation';
import { listWorkspaceTree } from '../contract';
import { describeError, pluralize } from '../lib/format';
import { workspaceBasename } from '../lib/view';
import type { PrepareFileMention } from '../lib/fileMention';
import { useFileMention } from './FileMention';
import { DockFileTabs, type DockFiles } from './DockFileTabs';
import { canPreviewSource, type DockTreePosition } from '../lib/fileSnapshot';
import { validTabPath } from '../lib/fileTabs';
import { watchVisibility, windowVisible } from '../lib/visibility';
import { FileTreeFilter } from './FileTreeFilter';
import { changedFolder, fileActionKeys, fileActionsKey, gitTicket, treeGitStatus, type FileGitBadge, type TreeGitStatus } from '../lib/fileTreeGit';
import {
  FILES_EMPTY_LABEL,
  addDirectoryPage,
  ancestorDirectories,
  directoryTree,
  directoryExpansion,
  nextDirectoryPage,
  type DirectoryPages,
  expandAncestors,
  handleTreeKey,
  pickTreeFocus,
  pruneTreeFolders,
  refreshedTreeFocus,
  restoreTreeFolders,
  treePageIndex,
  treePosition,
  toggleExpanded,
  truncatedTreeNotice,
  visibleTreeRows,
  type FileTreeRow,
  type TreePosition,
} from '../lib/fileTree';
import {
  defaultOpenInEditor,
  editorIdFromMenuId,
  editorMenuId,
  openInMenuSections,
  quickOpenMenuSections,
  terminalMenuHandlers,
  terminalMenuSections,
  isExternalTerminal,
} from '../lib/openIn';
import {
  fileMenuPosition,
  getContextMenuRequest,
  showContextMenu,
  toContextSections,
  type ContextMenuIcon,
  type ContextMenuItem,
} from './ContextMenu';

const TREE_ICONS: Record<string, ContextMenuIcon> = {
  'file-open': FileText,
  'file-open-editor': FolderOpen,
  'file-reveal': FolderOpen,
  reveal: FolderOpen,
};

function isTreeKey(key: string): boolean {
  return (
    key === 'ArrowDown' ||
    key === 'ArrowUp' ||
    key === 'ArrowLeft' ||
    key === 'ArrowRight' ||
    key === 'Home' ||
    key === 'End' ||
    key === 'Enter' ||
    key === ' '
  );
}

// A queued activation may arrive after resize, a split or a chat switch.
// Inert prevents new input but cannot retract an already dispatched event.
function guardHiddenTree(event: SyntheticEvent<HTMLElement>) {
  if (!event.currentTarget.closest('[hidden],[inert]')) return;
  event.preventDefault();
  event.stopPropagation();
}

function canRestoreTree(panel: HTMLElement | null) {
  return !!panel && panel.isConnected && !panel.closest('[hidden],[inert]') && windowVisible() &&
    document.hasFocus() && !document.querySelector('[aria-modal="true"],dialog[open]');
}

function rowInView(view: HTMLElement, row: HTMLElement, keyboard = false) {
  if (row.checkVisibility?.() === false) return false;
  const box = view.getBoundingClientRect();
  const item = row.getBoundingClientRect();
  // Only compare measured coordinates. The tree can be mounted before layout.
  if (!box.height && !item.height) return true;
  const top = Math.max(0, box.top);
  const bottom = Math.min(window.innerHeight, box.bottom);
  if (item.bottom <= top || item.top >= bottom || item.height <= 0) return false;
  // A pointer can deliberately hit the exposed part of a clipped row.
  return !keyboard || (item.top >= top - 1 && item.bottom <= bottom + 1);
}

function rowOffset(view: HTMLElement, row: HTMLElement) {
  const box = view.getBoundingClientRect();
  if (!box.height) return null;
  const offset = (row.getBoundingClientRect().top - box.top) / box.height;
  return offset >= 0 && offset < 1 ? offset : null;
}

/** Only the Files scroller moves. Fractions survive dock resizing and zoom. */
function revealRow(view: HTMLElement, row: HTMLElement, offset: number | null) {
  const box = view.getBoundingClientRect();
  if (!box.height || !view.clientHeight) return;
  const rect = row.getBoundingClientRect();
  const top = Math.max(0, Math.min(box.height - rect.height, (offset ?? 0.5) * box.height));
  const scale = view.currentCSSZoom || box.height / view.clientHeight;
  const distance = rect.top - box.top - top;
  view.scrollTop += distance / scale;
  // WebKit floors scrollTop in both directions at fractional zoom. Correct
  // that residual once so paging back up does not drift down the viewport.
  const residual = row.getBoundingClientRect().top - box.top - top;
  if (Math.abs(residual) >= 0.75) {
    view.scrollTop += Math.round(residual / scale);
  }
}

const EMPTY_PAGES: DirectoryPages = new Map();

interface DirectoryLoad {
  owner: object;
  query: WorkspaceDirectoryQuery;
  purpose: 'open' | 'root' | 'more' | 'reveal';
  anchor?: HTMLElement;
}

interface FilesPanelProps {
  dockFiles?: DockFiles;
  roomy?: boolean;
  beside?: boolean;
  returnPosition?: TreePosition;
  treeNavigation?: TreeNavigation;
  onPositionHandled?: (position: TreePosition, missing?: boolean) => void;
  open: boolean;
  workspacePath: string;
  /** Change of active chat or agent invalidates opt-in and any pending badges. */
  statusScope?: string;
  /** Workspace-relative path currently shown in the file viewer (if any). */
  activePath: string | null;
  /** Bind a pending source read to this listing without selecting any rows. */
  pendingPath?: string | null;
  /**
   * T105: bumped by App after a debounced `workspace-files-changed` batch while
   * this tab is open. Refetches the tree in place; the expanded-dir set, active
   * row and current rows stay mounted while the new listing loads.
   */
  watchTick?: number;
  editors: readonly OpenInEditor[];
  revealLabel: string;
  onClose: () => void;
  onOpenFile: (path: string) => void;
  canCopyPath?: () => boolean;
  onReviewFile?: (target: FilesReviewTarget, anchor: HTMLElement) => void;
  prepareMention?: PrepareFileMention;
  onOpenInEditor: (path: string | null, editorId: string | null) => void;
  onReveal: (path: string | null) => void;
}

export function FilesPanel(props: FilesPanelProps) {
  // Drop all rows, selection, outstanding requests and filter text together
  // before painting a different project, including a switch back to this root.
  return <WorkspaceFiles key={props.workspacePath} {...props} />;
}

function WorkspaceFiles({
  open,
  dockFiles,
  roomy,
  beside,
  returnPosition,
  treeNavigation,
  onPositionHandled,
  workspacePath,
  statusScope,
  activePath,
  pendingPath,
  watchTick = 0,
  editors,
  revealLabel,
  onClose,
  onOpenFile: openSource,
  canCopyPath,
  onReviewFile,
  prepareMention,
  onOpenInEditor,
  onReveal,
}: FilesPanelProps) {
  const parked = !!beside && !roomy;
  const panel = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (parked && open && panel.current?.contains(document.activeElement) &&
        !document.hidden && !document.querySelector('[aria-modal="true"],dialog[open]')) {
      document.getElementById('dock-tab-files')?.focus({ preventScroll: true });
    }
  }, [parked, open]);
  const [filter, setFilter] = useState('');
  // A shared dock may survive a session or agent change. Retire its search
  // before displaying the new owner's controls, but retain tree expansion.
  useLayoutEffect(() => setFilter(''), [statusScope]);
  const filterRef = useRef<HTMLInputElement>(null);
  const [files, setFiles] = useState<WorkspaceFileMatch[]>([]);
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const retry = useRef<HTMLButtonElement>(null);
  const interrupted = useRef<object | null>(null);
  const restore = useRef<{
    peers: ReadonlySet<string>; verified: boolean;
    request: object; path: string; kind: FileTreeRow['kind']; offset: number | null; focus: boolean;
  } | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [limit, setLimit] = useState(0);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set<string>());
  const [activeTreePath, setActiveTreePath] = useState<string | null>(null);
  const [refreshTick, setRefreshTick] = useState(0);

  const requestRef = useRef(0);
  // Mirror of the active row kept in a ref so a keydown that lands in the same
  // task as a focus change (Tab/click → arrow) always reads the current row.
  const activeTreePathRef = useRef<string | null>(null);
  const rowRefs = useRef(new Map<string, HTMLDivElement>());
  const viewport = useRef<HTMLDivElement>(null);
  const pageAnchor = useRef<{ request: object; index: number; top: number; offset: number | null } | null>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;

  const [pages, setPages] = useState(EMPTY_PAGES);
  const [job, setJob] = useState<DirectoryLoad | null>(null);
  const [failed, setFailed] = useState<DirectoryLoad | null>(null);
  const loadDirectory = useWorkspaceDirectory();
  const directoryButton = useRef<HTMLButtonElement>(null);
  const pageFocus = useRef<{ path: string; anchor: HTMLElement } | null>(null);
  const tree = useMemo(() => directoryTree(files.map(file => file.path), pages), [files, pages]);
  const shown = useMemo(() => directoryExpansion(pages, expanded), [pages, expanded]);
  const rows = useMemo(() => visibleTreeRows(tree, shown), [tree, shown]);
  const more = nextDirectoryPage(pages, activeTreePath, shown);
  const openPage = activeTreePath && shown.has(activeTreePath) ? pages.get(activeTreePath) : undefined;

  const [notice, setNotice] = useState<string | null>(null);

  const selectTreePath = useCallback((path: string | null) => {
    activeTreePathRef.current = path;
    setActiveTreePath(path);
  }, []);

  const scope = useMemo(() => ({}), [statusScope]);
  const [enabledFor, setEnabledFor] = useState<object | null>(null);
  const showGit = enabledFor === scope;
  const ticket = useRef<{ owner: object; value: string; shared: boolean } | null>(null);
  const pendingGit = useRef<Promise<void> | null>(null);
  const request = useMemo(() => ({}), [scope, showGit, open, workspacePath, watchTick, refreshTick]);
  const firstRequest = useRef(request);
  const jumpTick = returnPosition?.jump?.tick;
  // An explicit link can target an already mounted Files panel. Capture its
  // first request only, so later refreshes can never revive a missed jump.
  useLayoutEffect(() => {
    if (jumpTick !== undefined) firstRequest.current = request;
  }, [jumpTick]);
  const copyListing = useMemo(() => ({}), [request, filter, pages]);
  const copyListingRef = useRef(copyListing);
  useLayoutEffect(() => { copyListingRef.current = copyListing; }, [copyListing]);
  const [answer, setAnswer] = useState<{
    request: object; scope: object; git: TreeGitStatus | null; snapshot?: WorkspaceTreeListing; shared?: boolean; review?: boolean; tick?: number;
  } | null>(null);
  const error = answer?.scope === scope ? failure : null;
  const listed = open && !parked && !loading && !filter.trim() && !error && answer?.request === request;
  const browsable = truncated || pages.size > 0;
  const listingTicket = listed && browsable ? answer?.snapshot?.git_ticket : undefined;
  const pending = listingTicket && job?.owner === copyListing ? job : null;
  const problem = listingTicket && failed?.owner === copyListing ? failed : null;
  const locating = listed && returnPosition?.jump?.kind === 'directory' && jumpTick === watchTick;
  const currentTree = listed && !pending && !locating;
  const mentions = useFileMention(currentTree ? prepareMention : undefined, 'files', workspacePath, rows);
  const disclose = open && !showGit && answer?.request === request && answer.shared && !error;
  const git = open && showGit && answer?.request === request ? answer.git : null;
  // Never replace a live listing or mint a new status ticket behind the
  // viewer. The ordinary tree refresh checks the target again on entry.
  useLayoutEffect(() => {
    if (!treeNavigation || (!open && !showGit)) return;
    treeNavigation.cancelLookup?.();
    treeNavigation.listed = () => answer?.snapshot && answer.tick === watchTick && !loading && !filter && !error &&
      (open ? answer.request === request : ticket.current?.owner === scope) ? answer.snapshot : null;
    return () => { treeNavigation.cancelLookup?.(); delete treeNavigation.listed; };
  }, [treeNavigation, open, showGit, loading, filter, error, answer, request, scope, watchTick]);
  const preview = open && !dockFiles?.compact ? dockFiles?.preview : undefined;
  const previewHere = useCallback((path: string, fromRow = false) => {
    if (!preview) return;
    // Keep the live filter with its workspace owner. A narrow dock parks
    // the tree and verifies fresh results when it becomes visible again.
    if (filter.trim()) {
      const position: DockTreePosition = { path, expanded: [], offset: null, beside: true };
      return preview(path, position);
    }
    if (loading || error || answer?.request !== request) return preview(path);
    const view = viewport.current;
    const row = rowRefs.current.get(path);
    const offset = view && row && view.contains(row) ? rowOffset(view, row) : null;
    const position: DockTreePosition = {
      ...treePosition(path, rows, offset, folder => validTabPath(folder) && !!filePaths(workspacePath, folder)),
      ...(fromRow && roomy ? { beside: true } : {}),
      ...(!truncated && !pages.size && !answer.snapshot?.git_ticket ? { unpaged: true } : {}),
    };
    preview(path, position);
  }, [preview, filter, loading, error, request, answer, rows, workspacePath, roomy, truncated, pages]);
  // Page names are verified separately. Never add them to the Git snapshot.
  const pagePaths = useMemo(() => {
    const result = new Map<string, FileTreeRow['kind']>();
    for (const { folder, entries, selected } of pages.values()) {
      if (folder) result.set(folder, 'directory');
      const prefix = folder ? folder + '/' : '';
      for (const child of entries) result.set(prefix + child.name, child.directory ? 'directory' : 'file');
      if (selected) result.set(prefix + selected, 'file');
    }
    return result;
  }, [pages]);
  const previewable = useMemo(() => {
    if (!preview || loading || error || answer?.request !== request || filter.trim()) return null;
    const paths = new Set(files.filter(file => matchesFileLabel(file) &&
      canPreviewSource(workspacePath, file.path)).map(file => file.path));
    for (const [path, kind] of pagePaths) {
      if (kind === 'file' && canPreviewSource(workspacePath, path)) paths.add(path);
    }
    return paths;
  }, [preview, request, answer, files, workspacePath, loading, error, filter, pagePaths]);
  const previewRow = useCallback((path: string, anchor: HTMLElement) => {
    if (previewable?.has(path) && copyListingRef.current === copyListing &&
        anchor.isConnected && !anchor.closest('[hidden],[inert]') &&
        rowRefs.current.get(path) === anchor && anchor.dataset.treePath === path) previewHere(path, true);
  }, [previewable, copyListing, previewHere]);

  // Do not expand a single branch until the first fresh listing verifies
  // the file or folder. Refresh, filtering or an interruption
  // consumes the hint without retrying it against a later answer.
  const reveal = useRef<TreePosition | null>(null);
  const canPreview = !!preview;
  useLayoutEffect(() => {
    if (!returnPosition) return;
    const discard = () => onPositionHandled?.(returnPosition);
    const jump = jumpTick !== undefined;
    if (request !== firstRequest.current || (jump ? !open || jumpTick !== watchTick : !canPreview) ||
        filter || (error && answer?.request === request) || !windowVisible()) {
      discard();
      return;
    }
    if (loading || answer?.request !== request) return;
    const incoming = treeNavigation?.incoming.get(returnPosition);
    if (incoming) treeNavigation?.incoming.delete(returnPosition);
    if (jump && (document.activeElement?.id !== 'dock-tab-files' || !document.hasFocus())) {
      discard();
      return;
    }
    const view = viewport.current;
    if (!view?.closest('[hidden],[inert]') && files.length <= 2000 && files.length <= limit &&
        !document.querySelector('[aria-modal="true"],dialog[open]')) {
      const verified = incoming?.listing === answer.snapshot && incoming?.page?.pages === pages
        ? incoming.page.folders : null;
      const folders = verified ?? (jump ? listedTreeTarget(returnPosition, workspacePath, { files, limit }) :
        restoreTreeFolders(returnPosition, files.filter(file => matchesFileLabel(file) && validTabPath(file.path) &&
          filePaths(workspacePath, file.path)).map(file => file.path)));
      const finish = (branch: ReadonlySet<string> | null) => {
        if (view && branch) {
          reveal.current = returnPosition;
          setExpanded(previous => jump ? new Set([...previous, ...branch]) : branch);
          selectTreePath(returnPosition.path);
          discard();
        } else if (jump) onPositionHandled?.(returnPosition, true);
        else discard();
      };
      // Reply links enter Files before the listing arrives. Check one
      // missing folder against that listing and yield to newer navigation.
      if (view && !folders && !incoming && returnPosition.jump?.kind === 'directory' && answer.snapshot) {
        const query = omittedTreeQuery(returnPosition, workspacePath, answer.snapshot);
        if (query) return loadDirectory(workspacePath, query.ticket, query.directory, receipt => {
          if (viewport.current !== view || liveRequest.current !== request || !canRestoreTree(panel.current) ||
              document.activeElement?.id !== 'dock-tab-files') return discard();
          const page = verifiedTreePage(returnPosition, workspacePath, query.directory, receipt);
          if (page) setPages(page.pages);
          finish(page?.folders ?? null);
        });
      }
      finish(folders);
    } else discard();
  }, [returnPosition, onPositionHandled, request, canPreview, filter, error, loading, answer, files, limit,
    workspacePath, selectTreePath, jumpTick, treeNavigation, open, watchTick, pages, loadDirectory]);

  useLayoutEffect(() => {
    const position = reveal.current;
    if (!position || returnPosition) return;
    reveal.current = null;
    const view = viewport.current;
    const row = rowRefs.current.get(position.path);
    if (row && view && request === firstRequest.current && activeTreePath === position.path &&
        view.contains(row) && row.dataset.treeKind === (position.jump?.kind ?? 'file') &&
        !view.closest('[hidden],[inert]') && windowVisible() && !filter && !loading && !error) {
      if (position.jump) {
        if (!document.hasFocus() || document.activeElement?.id !== 'dock-tab-files') return;
        row.focus({ preventScroll: true });
      }
      revealRow(view, row, position.offset);
    }
  }, [returnPosition, activeTreePath, request, filter, loading, error]);

  // Clear markers synchronously through the request identity, including
  // A → B → A and a hidden pane reopening. Coalesce watcher bursts while
  // Git is busy, without holding up ordinary listings or disabling status.
  useEffect(() => {
    if (!open) return;
    const id = ++requestRef.current;
    setNotice(null);
    setJob(null);
    setFailed(null);
    setLoading(true);
    // Inspect actual focus at completion. A user can move to chat or another
    // row while the watcher request is waiting, even while Git is busy.
    function rememberFocus(verified = false) {
      const prior = restore.current;
      restore.current = null;
      if (answer?.scope !== scope || interrupted.current === request || getContextMenuRequest() ||
          !canRestoreTree(panel.current) ||
          filterRef.current?.value.trim() || liveRequest.current !== request) return;
      const active = document.activeElement;
      const view = viewport.current;
      const path = active instanceof HTMLElement && active.dataset.treePath;
      if (view && active instanceof HTMLElement && path && rowRefs.current.get(path) === active &&
          view.contains(active)) {
        const previous = rows.find(row => row.path === path);
        if (!previous || previous.kind !== active.dataset.treeKind) return;
        const peers = new Set(rows.filter(row => row.parentPath === previous.parentPath &&
          row.kind === previous.kind).map(row => row.path));
        restore.current = {
          request, path, kind: previous.kind, peers, verified,
          offset: rowOffset(view, active), focus: true,
        };
      } else if (prior && retry.current && (active === document.body || panel.current?.contains(active))) {
        restore.current = { ...prior, request, verified, focus: active === retry.current };
      }
    }
    const prior = showGit && pendingGit.current;
    async function load() {
      if (prior) await prior;
      if (id !== requestRef.current) return;
      const priorTicket = showGit && ticket.current?.owner === scope ? ticket.current : null;
      const token = priorTicket?.value;
      try {
        const handoff = returnPosition && (jumpTick === undefined || jumpTick === watchTick) && firstRequest.current === request
          ? treeNavigation?.incoming.get(returnPosition) : undefined;
        // A page from an already-mounted panel belongs to its current ticket.
        // Keep status opt-in intact and never reread Git to reveal that page.
        const incoming = !showGit || (handoff?.page && handoff.listing === answer?.snapshot &&
          token && handoff.listing.git_ticket === token) ? handoff : undefined;
        const listing = incoming?.listing ?? await listWorkspaceTree(2000, workspacePath, token);
        if (id !== requestRef.current) return;
        const received = gitTicket(listing.git_ticket);
        // A rejected ticket can only be replaced by a new ordinary listing.
        // A later watcher update cannot silently resume a different checkout.
        const shared = listing.git_scope === 'managed';
        const review = listing.git_scope === 'refresh';
        const validScope = (shared || listing.git_scope === undefined) &&
          (!showGit || (received === token && priorTicket?.shared === shared));
        ticket.current = received && validScope
          ? { owner: scope, value: received, shared } : null;
        rememberFocus(validScope && (listing.git_ticket === undefined || !!ticket.current));
        setFailure(null);
        setPages(ticket.current && incoming?.page ? incoming.page.pages : EMPTY_PAGES);
        setFiles(listing.files);
        setLimit(listing.limit);
        setTruncated(listing.truncated);
        setAnswer({
          request, scope, tick: watchTick, shared: shared && !!ticket.current, review,
          snapshot: ticket.current ? listing : { files: listing.files, limit: listing.limit, truncated: listing.truncated },
          git: validScope ? treeGitStatus(listing, token) : null,
        });
      } catch (reason: unknown) {
        if (id !== requestRef.current) return;
        rememberFocus();
        setPages(EMPTY_PAGES);
        setFiles([]);
        setTruncated(false);
        setAnswer({ request, scope, git: null });
        setFailure(showGit ? 'Refresh Files or turn off Git status and try again.' : describeError(reason));
      } finally {
        if (id === requestRef.current) setLoading(false);
      }
    }
    const task = load();
    if (showGit) {
      pendingGit.current = task;
      void task.then(() => {
        if (pendingGit.current === task) pendingGit.current = null;
      });
    }
    return () => {
      if (requestRef.current === id) requestRef.current += 1;
    };
  }, [open, workspacePath, scope, request, showGit]);

  useLayoutEffect(() => {
    if (currentTree && !truncated && files.length <= limit) {
      setExpanded(previous => pruneTreeFolders(previous, tree));
    }
  }, [currentTree, truncated, files, limit, tree]);

  useLayoutEffect(() => {
    const position = restore.current;
    if (!position || position.request !== request || loading || answer?.request !== request) return;
    const active = document.activeElement;
    if (returnPosition || filter.trim() || !canRestoreTree(panel.current) || getContextMenuRequest() ||
        answer.scope !== scope || interrupted.current === request ||
        (active !== document.body && !panel.current?.contains(active))) {
      restore.current = null;
      return;
    }
    // Keep Retry mounted while its request runs. A path can change from
    // file to folder without React replacing the focused element.
    const sameRow = active instanceof HTMLElement && active.dataset.treePath === position.path;
    const focus = position.focus && (active === document.body || sameRow);
    if (error !== null) {
      if (focus) retry.current?.focus({ preventScroll: true });
      return;
    }
    restore.current = null;
    // Preserve the exact row or a known sibling. Newly arrived files,
    // namesakes in other branches and replacements never inherit focus.
    const eligible = rows.filter(row => (position.peers.has(row.path) && row.kind === position.kind) ||
      (row.kind === 'directory' && position.path.startsWith(row.path + '/')));
    const path = refreshedTreeFocus(eligible, position.path, position.kind);
    const row = path && rowRefs.current.get(path);
    const view = viewport.current;
    const snapshot = position.verified && answer.tick === watchTick ? answer.snapshot : undefined;
    const kind = row && row.dataset.treeKind;
    if (!snapshot || snapshot.truncated !== false || !path || !row || !view || !view.contains(row) ||
        row.closest('[hidden],[inert]') || (kind !== 'file' && kind !== 'directory') ||
        !listedTreeTarget({ path, expanded: [], offset: null, jump: { kind, tick: watchTick } }, workspacePath, snapshot)) {
      if (focus) {
        const tab = document.getElementById('dock-tab-files');
        if (!rows.length && snapshot?.truncated === false) filterRef.current?.focus({ preventScroll: true });
        else if (tab?.getAttribute('aria-selected') === 'true' && !tab.closest('[hidden],[inert]')) {
          tab.focus({ preventScroll: true });
        }
      }
      return;
    }
    selectTreePath(path);
    if (focus && active !== row) row.focus({ preventScroll: true });
    // A replacement must not undo a deliberate scroll away either.
    if (position.offset !== null) revealRow(view, row, position.offset);
  }, [request, answer, scope, loading, error, returnPosition, filter, rows, selectTreePath, watchTick, workspacePath]);

  // A viewer read and a tree listing can settle in either order. Follow
  // the initial listing once, never a later refresh or an interrupted read.
  const source = pendingPath ?? activePath;
  const follow = useRef<{ path: string | null; listing: object | null }>({ path: null, listing: null });
  const localOpen = useRef<string | null>(null);
  const stopFollowing = useCallback(() => {
    follow.current.listing = null;
    setJob(previous => previous?.purpose === 'reveal' ? null : previous);
  }, []);
  useLayoutEffect(() => {
    const interrupt = () => {
      interrupted.current = liveRequest.current;
      restore.current = null;
    };
    window.addEventListener('blur', interrupt);
    const stop = watchVisibility(() => {
      interrupt();
      stopFollowing();
      if (!windowVisible()) setJob(null);
    });
    return () => {
      stop();
      window.removeEventListener('blur', interrupt);
    };
  }, [stopFollowing]);
  const onOpenFile = useCallback((path: string) => {
    // A tree activation already has a local scroll position.
    localOpen.current = path;
    stopFollowing();
    openSource(path);
  }, [openSource, stopFollowing]);

  const requestDirectory = useCallback((query: WorkspaceDirectoryQuery, purpose: DirectoryLoad['purpose'],
    anchor?: HTMLElement) => {
    if (!currentTree || !listingTicket || copyListingRef.current !== copyListing || !windowVisible() ||
        !panel.current || panel.current.closest('[hidden],[inert]') ||
        (query.folder && !visibleWorkspacePath(workspacePath, query.folder)) ||
        (anchor && !panel.current.contains(anchor))) return false;
    setFailed(null);
    setJob({ owner: copyListing, query, purpose, anchor });
    return true;
  }, [currentTree, listingTicket, copyListing, workspacePath]);

  const revealSource = pending?.purpose === 'reveal' && source === activePath ? source : null;
  useLayoutEffect(() => {
    if (!pending || !listingTicket) return;
    const { query, purpose, anchor } = pending;
    const { folder } = query;
    const selected = query.focus && (folder ? folder + '/' : '') + query.focus;
    if (selected && revealSource !== selected) {
      setJob(null);
      return;
    }
    return loadDirectory(workspacePath, listingTicket, query, receipt => {
      setJob(null);
      if (copyListingRef.current !== pending.owner || !panel.current || panel.current.closest('[hidden],[inert]') ||
          !windowVisible() || (selected && (follow.current.listing !== request || follow.current.path !== selected))) return;
      const updated = addDirectoryPage(pages, query, receipt, path =>
        validTabPath(path) && visibleWorkspacePath(workspacePath, path));
      if (!receipt || !updated) {
        if (selected) stopFollowing();
        setFailed(pending);
        return;
      }
      setPages(updated);
      if (purpose === 'open') setExpanded(previous => new Set(previous).add(folder));
      const first = receipt.entries[0];
      if (anchor && anchor === document.activeElement && canRestoreTree(panel.current)) {
        if (!first) filterRef.current?.focus({ preventScroll: true });
        else pageFocus.current = { path: (folder ? folder + '/' : '') + first.name, anchor };
      }
    });
  }, [pending, listingTicket, loadDirectory, workspacePath, request, pages, revealSource, stopFollowing]);

  useLayoutEffect(() => {
    const target = pageFocus.current;
    pageFocus.current = null;
    if (!target || !currentTree || !canRestoreTree(panel.current) ||
        (document.activeElement !== target.anchor && document.activeElement !== document.body)) return;
    const view = viewport.current;
    const row = rowRefs.current.get(target.path);
    if (view && row && view.contains(row)) {
      row.focus({ preventScroll: true });
      revealRow(view, row, null);
    }
  }, [rows, currentTree]);

  useLayoutEffect(() => {
    if (follow.current.path !== source) {
      follow.current = { path: source, listing: localOpen.current === source ? null : request };
    }
    localOpen.current = null;
    if (!follow.current.listing) return;
    if (!source || follow.current.listing !== request || !open || filter || returnPosition ||
        !windowVisible() || (answer?.request === request && error !== null)) {
      stopFollowing();
      return;
    }
    if (source !== activePath || loading || answer?.request !== request) return;
    const view = viewport.current;
    const target: TreePosition = { path: source, expanded: [], offset: null, jump: { kind: 'file', tick: watchTick } };
    if (!view || view.closest('[hidden],[inert]') || view.contains(document.activeElement)) {
      stopFollowing();
      return;
    }
    // A single exact parent lookup can verify an omitted active source,
    // even when it belongs to a later page. Never recursively load siblings.
    const split = source.lastIndexOf('/');
    const folder = split < 0 ? '' : source.slice(0, split);
    const focus = source.slice(split + 1);
    const page = pages.get(folder);
    const confirmed = page?.selected === focus || page?.entries.some(child => !child.directory && child.name === focus);
    const paged = pages.has('') || ancestorDirectories(source).some(parent => pages.has(parent));
    if (!confirmed && (paged || !listedTreeTarget(target, workspacePath, { files, limit }))) {
      if (pending?.purpose === 'reveal') return;
      if (!problem && validTabPath(source) && visibleWorkspacePath(workspacePath, source) &&
          requestDirectory({ folder, after: null, focus }, 'reveal')) return;
      stopFollowing();
      return;
    }
    const next = expandAncestors(expanded, source);
    if (next !== expanded) {
      setExpanded(next);
      return;
    }
    stopFollowing();
    const row = rowRefs.current.get(source);
    if (!row || !view.contains(row) || row.dataset.treeKind !== 'file') return;
    selectTreePath(source);
    const box = view.getBoundingClientRect();
    const rect = row.getBoundingClientRect();
    if (rect.top < box.top || rect.bottom > box.bottom) revealRow(view, row, null);
  }, [source, activePath, request, answer, open, filter, returnPosition, loading, error, watchTick,
    workspacePath, files, limit, expanded, selectTreePath, stopFollowing, pages, pending, problem, requestDirectory]);

  // Active row follows: current row → open viewer file → first row, so the
  // roving tabindex always has a reachable row. T72: the dock tab strip keeps
  // keyboard focus when a tab is switched with ←/→, so opening Files no longer
  // steals focus into the tree; Tab enters the tree on the active row and the
  // tree's own ↑/↓/←/→/Home/End/Enter/Space handling is unchanged.
  useEffect(() => {
    if (!open || loading || error !== null || returnPosition || activeTreePathRef.current !== activeTreePath) return;
    const preferred = pickTreeFocus(rows, [activeTreePath, activePath]);
    if (preferred === null) return;
    if (preferred !== activeTreePathRef.current) {
      selectTreePath(preferred);
    }
  }, [open, loading, error, rows, activeTreePath, activePath, selectTreePath, returnPosition]);

  const toggleDir = useCallback((path: string) => {
    if (!currentTree) return;
    selectTreePath(path);
    if (!shown.has(path) && listingTicket) {
      requestDirectory({ folder: path, after: null, focus: null }, 'open');
      return;
    }
    setExpanded(previous => toggleExpanded(previous, path));
  }, [currentTree, listingTicket, shown, requestDirectory, selectTreePath]);

  const activateRow = useCallback((row: FileTreeRow) => {
    selectTreePath(row.path);
    if (row.kind === 'directory') toggleDir(row.path);
    else onOpenFile(row.path);
  }, [onOpenFile, selectTreePath, toggleDir]);

  function focusRow(path: string) {
    selectTreePath(path);
    rowRefs.current.get(path)?.focus();
  }

  // The last listing stays painted through a refresh. Only a live row may
  // initiate an action, even if a queued event reaches us before loading flips.
  function guardTreeAction(event: ReactMouseEvent<HTMLDivElement> | ReactKeyboardEvent<HTMLDivElement>) {
    const keyboard = 'key' in event;
    const menu = keyboard && fileActionsKey(event);
    const view = event.currentTarget;
    const row = (event.target as Element).closest<HTMLElement>('[data-tree-path]');
    const path = row?.dataset.treePath;
    const expand = keyboard && event.key === 'ArrowRight' && listingTicket && !event.ctrlKey && !event.metaKey && !event.altKey &&
      row?.dataset.treeKind === 'directory' && path && !shown.has(path);
    if (keyboard && !menu && !expand && (event.ctrlKey || event.metaKey ||
        (event.key !== 'Enter' && (event.key !== ' ' || event.altKey)))) return;
    if (keyboard && event.altKey && (!path || !previewable?.has(path))) return;
    const deliberate = !keyboard || (!event.repeat && !event.nativeEvent.isComposing &&
      event.nativeEvent.keyCode !== 229 && !event.getModifierState('AltGraph') &&
      (menu || (row === document.activeElement && path === activeTreePathRef.current)));
    if (deliberate && currentTree && !event.defaultPrevented && liveRequest.current === request &&
        view === viewport.current && windowVisible() && row && path && rowRefs.current.get(path) === row &&
        row.isConnected && !row.closest('[hidden],[inert],[aria-disabled="true"]')) {
      if (rowInView(view, row, keyboard)) {
        setNotice(null);
        return;
      }
      if (keyboard && row === document.activeElement) {
        revealRow(view, row, null);
        if (rowInView(view, row, true)) setNotice(path);
      }
    }
    event.preventDefault();
    event.stopPropagation();
  }

  function handleTreeKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    const page = event.key === 'PageDown' || event.key === 'PageUp';
    if ((!page && !isTreeKey(event.key)) || event.defaultPrevented || event.altKey || event.ctrlKey ||
        event.metaKey || event.shiftKey || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
        event.getModifierState('AltGraph') || !open || loading || error || filter.trim() || answer?.request !== request ||
        !windowVisible() || !document.hasFocus() || event.currentTarget.closest('[hidden],[inert]')) return;
    const path = activeTreePathRef.current;
    const row = path && rowRefs.current.get(path);
    // A queued key must belong to this exact row, even if focus moved
    // between dispatch and bubbling. Repeat navigation, never activation.
    if (!row || row !== event.target || document.activeElement !== row) return;
    if (page) {
      const index = rows.findIndex(row => row.path === path);
      if (index < 0) return;
      const view = event.currentTarget;
      const neighbor = row.nextElementSibling ?? row.previousElementSibling;
      const box = row.getBoundingClientRect();
      const pitch = neighbor ? Math.abs(box.top - neighbor.getBoundingClientRect().top) : box.height;
      const target = treePageIndex(index, rows.length, view.getBoundingClientRect().height, pitch, event.key === 'PageDown');
      if (target === null) return;
      const next = rowRefs.current.get(rows[target]!.path);
      if (!next) return;
      event.preventDefault();
      event.stopPropagation();
      // Reuse the fractional anchor across consecutive page keys. A scroll,
      // tree refresh or move to another row starts a new sequence.
      const prior = pageAnchor.current;
      const offset = prior?.request === request && prior.index === index && prior.top === view.scrollTop ?
        prior.offset : rowOffset(view, row);
      next.focus({ preventScroll: true });
      revealRow(view, next, offset);
      pageAnchor.current = { request, index: target, top: view.scrollTop, offset };
      return;
    }
    if (event.repeat && (event.key === 'Enter' || event.key === ' ')) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    const result = handleTreeKey(rows, path, event.key, expanded);
    if (result === null) return;
    event.preventDefault();
    event.stopPropagation();
    if (result.togglePath !== undefined) {
      toggleDir(result.togglePath);
    }
    if (result.openPath !== undefined) {
      onOpenFile(result.openPath);
      return;
    }
    if (result.focusPath !== undefined) focusRow(result.focusPath);
  }

  // Menus are mounted outside the tree and can outlive their row. Authorize
  // against the committed listing and drop a pending menu on any refresh.
  const liveRequest = useRef<object | null>(null);
  useLayoutEffect(() => {
    liveRequest.current = request;
    return () => { liveRequest.current = null; };
  }, [request]);
  const review = useMemo(() => {
    if (!onReviewFile || !git || loading) return undefined;
    return (path: string, anchor: HTMLElement) => {
      const listing = ticket.current;
      if (!listing || liveRequest.current !== request || listing.owner !== scope ||
          !git.files.has(path) || !anchor.isConnected ||
          anchor.closest('[hidden], [inert], [aria-disabled="true"]')) return;
      onReviewFile({ expectedWorkspace: workspacePath, path, statusTicket: listing.value }, anchor);
    };
  }, [onReviewFile, request, scope, git, loading, workspacePath]);

  const terminalOptions = useMemo(() => terminalMenuSections(editors), [editors]);
  const openRowMenu = useCallback((
    event: ReactMouseEvent<HTMLDivElement> | ReactKeyboardEvent<HTMLElement>,
    row: Pick<FileTreeRow, 'name' | 'path' | 'kind'> & { dir?: string },
    filtered = false,
    filteredMention?: ContextMenuItem | null,
    option?: HTMLElement,
  ) => {
    event.preventDefault();
    event.stopPropagation();
    if (!filtered) selectTreePath(row.path);
    const anchor = option ?? event.currentTarget;
    const box = anchor.getBoundingClientRect();
    const at = 'clientX' in event ? { x: event.clientX, y: event.clientY }
      : { x: Math.round(box.left + 12), y: Math.round(box.bottom) };
    const defaultEditorId = defaultOpenInEditor(editors);
    const isFile = row.kind === 'file';
    const query = filterRef.current?.value;
    const focus = filtered ? filterRef.current : anchor;
    const listed = filtered
      ? row.dir !== undefined && matchesFileLabel({ name: row.name, path: row.path, dir: row.dir })
      : !loading && !error && answer?.request === request && (pagePaths.get(row.path) === row.kind ||
        files.some(file => matchesFileLabel(file) && (isFile ? file.path === row.path : file.path.startsWith(row.path + '/')) &&
          filePaths(workspacePath, file.path)));
    const current = () => open && copyListingRef.current === copyListing && anchor.isConnected &&
      !anchor.closest('[hidden], [inert], [aria-disabled="true"]') && (canCopyPath?.() ?? true) &&
      (filtered ? query === filterRef.current?.value && anchor.dataset.filterPath === row.path
        : rowRefs.current.get(row.path) === anchor && anchor.dataset.treePath === row.path &&
          !!viewport.current && windowVisible() && rowInView(viewport.current, anchor));
    const copy = filePathMenu(listed ? filePaths(workspacePath, row.path) : null, current, focus);
    const peek: ContextMenuItem | null = isFile && listed && preview && canPreviewSource(workspacePath, row.path)
      ? { id: 'file-preview-source', label: 'Preview beside chat', icon: Eye,
          shortcut: 'Alt+Enter', onSelect: () => { if (current()) previewHere(row.path, !filtered); } }
      : null;
    const inspect: ContextMenuItem | null = isFile && focus && review && git?.files.has(row.path)
      ? {
        id: 'file-review', label: 'Review uncommitted change', icon: GitCompareArrows,
        onSelect: () => {
          if (!anchor.isConnected || anchor.closest('[hidden], [inert], [aria-disabled="true"]') ||
              (filtered ? query !== filterRef.current?.value : !current())) return;
          review(row.path, focus);
        },
      } : null;
    const mention = filtered ? filteredMention : isFile ? mentions.item(anchor, row.path) : null;
    const specs = isFile
      ? quickOpenMenuSections({ editors, revealLabel })
      : openInMenuSections({ editors, defaultEditorId, revealLabel });
    const handlers: Record<string, { onSelect: () => void; restoreFocusOnSelect?: boolean }> = {
      ...terminalMenuHandlers(editors, (id) => onOpenInEditor(row.path, id)),
      'file-open': {
        onSelect: () => onOpenFile(row.path),
      },
      'file-open-editor': {
        restoreFocusOnSelect: true,
        onSelect: () => onOpenInEditor(row.path, null),
      },
      'file-reveal': {
        restoreFocusOnSelect: true,
        onSelect: () => onReveal(row.path),
      },
      reveal: {
        restoreFocusOnSelect: true,
        onSelect: () => onReveal(row.path),
      },
    };
    for (const editor of editors) {
      if (!editor.available || isExternalTerminal(editor.id)) continue;
      handlers[editorMenuId(editor.id)] = {
        restoreFocusOnSelect: true,
        onSelect: () => onOpenInEditor(row.path, editorIdFromMenuId(editorMenuId(editor.id))),
      };
    }
    // A global menu can outlive its row when switching workspace or updating
    // the filter. Never apply a relative path to the new project.
    for (const handler of Object.values(handlers)) {
      const select = handler.onSelect;
      handler.onSelect = () => {
        if (current()) select();
      };
    }
    showContextMenu({
      x: at.x,
      y: at.y,
      label: `File actions for ${row.name}`,
      menuId: 'files-tree-context-menu',
      testId: 'context-menu-files-tree',
      width: inspect || peek ? 270 : 236,
      estimatedHeight: copy.length * 82 + (peek ? 40 : 0) + (inspect ? 40 : 0) + (isFile ? (mention ? 200 : 160) : 220) + (terminalOptions[0]?.items.length ?? 0) * 36,
      anchor: focus,
      sameFilePosition: 'key' in event ? fileMenuPosition(anchor, focus, () =>
        liveRequest.current === request && current() && (filtered
          ? filterRef.current === focus
          : activeTreePathRef.current === row.path && anchor.dataset.treeKind === row.kind)) : undefined,
      header: { title: row.name, meta: isFile ? 'File' : 'Folder' },
      sections: [
        ...(peek ? [{ id: 'preview', items: [peek] }] : []),
        ...(inspect ? [{ id: 'review', items: [inspect] }] : []),
        ...(mention ? [{ id: 'prompt', items: [mention] }] : []),
        ...toContextSections(specs, TREE_ICONS, handlers),
        ...copy,
      ],
    });
  }, [selectTreePath, editors, revealLabel, onOpenInEditor, onOpenFile, onReveal, terminalOptions, mentions, git, review,
    request, answer, files, pagePaths, copyListing, loading, error, open, workspacePath, canCopyPath, preview, previewHere]);

  function openProjectTerminalMenu(anchor: HTMLButtonElement) {
    const bounds = anchor.getBoundingClientRect();
    showContextMenu({
      x: Math.round(bounds.right - 236),
      y: Math.round(bounds.bottom + 4),
      label: 'Open project in external terminal',
      menuId: 'files-terminal-menu',
      width: 236,
      estimatedHeight: 76 + editors.length * 34,
      anchor,
      header: { title: workspaceBasename(workspacePath), meta: 'Project folder' },
      sections: toContextSections(terminalOptions, {}, terminalMenuHandlers(editors, (id) => {
        if (anchor.isConnected && !anchor.closest('[hidden], [inert]') && (canCopyPath?.() ?? true)) onOpenInEditor(null, id);
      })),
    });
  }

  const refresh = () => setRefreshTick((tick) => tick + 1);

  const folderAction = !listingTicket || locating ? null : pending ? 'cancel'
    : problem && problem.purpose !== 'reveal' ? 'retry'
    : more?.next ? 'more' : !pages.has('') ? 'root' : null;

  function browse(event: ReactMouseEvent<HTMLButtonElement>, purpose: 'root' | 'more' | 'retry' | 'cancel') {
    const anchor = directoryButton.current ?? event.currentTarget;
    if (event.defaultPrevented || !listed || !listingTicket || anchor.closest('[inert],[hidden]') ||
        !panel.current?.contains(anchor) || !windowVisible()) return;
    anchor.focus({ preventScroll: true });
    if (purpose === 'cancel') {
      stopFollowing();
      setJob(null);
    } else if (purpose === 'retry') {
      if (problem && problem.purpose !== 'reveal') requestDirectory(problem.query, problem.purpose, anchor);
    } else if (purpose === 'more') {
      if (more?.next) requestDirectory({ folder: more.folder, after: more.next, focus: null }, 'more', anchor);
    } else requestDirectory({ folder: '', after: null, focus: null }, 'root', anchor);
  }

  return (
    <section
      ref={panel}
      className="dock-panel files-panel"
      id={beside ? 'dock-files-tree' : 'dock-panel-files'}
      role={beside ? 'region' : 'tabpanel'}
      aria-label={beside ? 'File tree' : undefined}
      aria-labelledby={beside ? undefined : 'dock-tab-files'}
      hidden={!open || parked}
      inert={!open || parked}
      data-dock-panel={beside ? undefined : 'files'}
      data-files-panel={open && !parked ? 'open' : 'closed'}
      data-files-workspace={workspacePath}
      onClickCapture={guardHiddenTree}
      onContextMenuCapture={guardHiddenTree}
      onKeyDownCapture={event => { guardHiddenTree(event); stopFollowing(); }}
      onPointerDownCapture={stopFollowing}
      onWheelCapture={stopFollowing}
      onKeyDown={(event) => {
        if (event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
          return;
        }
        if (!event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
          if (event.key === '/' && event.target !== filterRef.current) {
            event.preventDefault();
            event.stopPropagation();
            filterRef.current?.focus();
            filterRef.current?.select();
            return;
          }
          if (event.key === 'ArrowDown' && event.target === filterRef.current && !filter.trim()) {
            const path = pickTreeFocus(rows, [activeTreePathRef.current, activePath]);
            if (path) {
              event.preventDefault();
              event.stopPropagation();
              focusRow(path);
            }
            return;
          }
        }
        if (event.key !== 'Escape') return;
        event.preventDefault();
        event.stopPropagation();
        if (pending) {
          setJob(null);
        } else if (filter) {
          setFilter('');
          filterRef.current?.focus();
        } else if (!event.repeat) closeRef.current();
      }}
    >
      {open && !beside && dockFiles && <DockFileTabs {...dockFiles} preview={preview ? path => previewHere(path) : dockFiles.preview} />}
      <div className="files-toolbar">
        <span className="files-toolbar-path" title={workspacePath}>
          <Folder size={13} strokeWidth={1.7} aria-hidden="true" />
          <span className="files-toolbar-name">{workspaceBasename(workspacePath)}</span>
          {tree.length > 0 && (
            <span className="files-toolbar-count muted tabular" data-files-count>
              {pages.size ? pluralize(rows.length, 'item') : pluralize(files.length, 'file')}
            </span>
          )}
        </span>
        {terminalOptions.length > 0 && (
          <button type="button" className="icon-button files-action" aria-haspopup="menu"
            aria-label="Open project in external terminal" title="Open project in external terminal"
            onClick={(event) => openProjectTerminalMenu(event.currentTarget)}>
            <SquareTerminal size={14} strokeWidth={1.7} aria-hidden="true" />
          </button>
        )}
        <button
          type="button"
          className="icon-button files-action files-git-toggle"
          aria-label="Show Git status"
          aria-pressed={showGit}
          aria-describedby={disclose ? 'files-git-scope' : undefined}
          disabled={!showGit && (loading || answer?.request !== request)}
          title={showGit ? 'Hide Git status' : disclose
            ? 'Show Git status using shared project Git metadata'
            : 'Show Git status for listed files'}
          onClick={() => setEnabledFor(showGit ? null : scope)}
        >
          <GitBranch size={14} strokeWidth={1.7} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="icon-button files-action"
          aria-label="Refresh files"
          title="Refresh files"
          onClick={refresh}
        >
          <RefreshCw
            size={14}
            strokeWidth={1.7}
            aria-hidden="true"
            className={loading ? 'spin' : undefined}
          />
        </button>
      </div>
      {disclose && (
        <div className="files-git-summary muted" id="files-git-scope">
          Git status reads this worktree and the project’s shared Git metadata.
        </div>
      )}
      {showGit && open && !error && (
        <div className="files-git-summary muted" role="status">
          {answer?.request !== request ? 'Checking Git status…'
            : answer.review ? 'Refresh Worktrees, then turn Git status off and on again.'
              : !git ? 'Git status unavailable for this project'
                : git.partial ? `Partial Git status · ${pluralize(git.files.size, 'change')} shown`
                  : git.files.size ? `Git · ${pluralize(git.files.size, 'changed file')}`
                    : 'No Git changes in listed files'}
        </div>
      )}
      <FileTreeFilter
        key={statusScope}
        current={canCopyPath}
        gitFiles={git?.files}
        onReview={review}
        inputRef={filterRef}
        open={open && !parked}
        value={filter}
        onChange={setFilter}
        activePath={beside ? dockFiles?.current ?? null : activePath}
        watchTick={watchTick}
        refreshTick={refreshTick}
        onRefresh={refresh}
        onOpenFile={onOpenFile}
        onPreview={preview ? previewHere : undefined}
        workspace={workspacePath}
        prepareMention={prepareMention}
        onMenu={(event, file, mention, option) => openRowMenu(event, { ...file, kind: 'file' }, true, mention, option)}
      />
        <div className="files-body" hidden={Boolean(filter.trim())}>
          {error !== null ? (
            <div className="files-state is-error" role="alert">
              <p className="files-state-title">Could not load files</p>
              <p className="files-state-detail">{error}</p>
              <button ref={retry} type="button" className="button files-retry"
                onMouseDown={event => {
                  // WebKit otherwise blurs the focused Retry before its click.
                  if (event.button === 0 && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey &&
                      document.activeElement === event.currentTarget) event.preventDefault();
                }}
                aria-disabled={loading} onClick={loading ? undefined : refresh}>
                <RefreshCw size={13} className={loading ? 'spin' : undefined} aria-hidden="true" />
                {loading ? 'Retrying…' : 'Retry'}
              </button>
            </div>
          ) : loading && rows.length === 0 ? (
            <div className="files-state" role="status">
              <Loader2 size={16} className="spin" aria-hidden="true" />
              <p className="files-state-title">Loading files…</p>
            </div>
          ) : tree.length === 0 && !truncated && !locating ? (
            <div className="files-state files-empty" role="status">
              <Folder size={18} strokeWidth={1.6} aria-hidden="true" />
              <p className="files-state-title">{FILES_EMPTY_LABEL}</p>
            </div>
          ) : (
            <>
              {(browsable || locating) && (
                <div className="files-notice" data-files-truncated={truncated ? 'true' : undefined}>
                  <span role="status">
                    {pending || locating ? 'Loading folder…' : problem ? 'Folder unavailable. Refresh Files or try again.'
                      : !listed ? 'Updating Files…' : !listingTicket ? 'Refresh Files to browse folders.'
                      : !pages.size ? truncatedTreeNotice(files.length)
                      : openPage && !openPage.entries.length && !openPage.selected ? 'No visible entries in this folder.'
                      : !tree.length ? 'No visible entries.' : more?.next ? 'More items available.'
                      : 'Open a folder to see its contents.'}
                  </span>{' '}
                  {folderAction && <button type="button" ref={directoryButton} className="button button-quiet"
                    data-directory-root={folderAction === 'root' ? '' : undefined}
                    data-directory-more={folderAction === 'more' ? more?.folder : undefined}
                    data-directory-retry={folderAction === 'retry' ? '' : undefined}
                    aria-label={folderAction === 'more' ? 'Load more in ' + (more?.folder || 'project root') : undefined}
                    onClick={event => browse(event, folderAction)}>
                    {folderAction === 'cancel' ? 'Cancel' : folderAction === 'retry' ? 'Retry'
                      : folderAction === 'more' ? 'Load more' : 'Browse folders'}
                  </button>}
                  {folderAction === 'more' && !pages.has('') && <> <button type="button" className="button button-quiet"
                    data-directory-root="" onClick={event => browse(event, 'root')}>Browse folders</button></>}
                </div>
              )}
              <span className="sr-only" aria-live="polite" aria-atomic="true">
                {currentTree && notice && activeTreePath === notice && 'Showing ' + notice + '. Press again to activate.'}
              </span>
              <div
                ref={viewport}
                className="files-tree"
                role="tree"
                aria-keyshortcuts="PageDown PageUp"
                aria-label="Workspace files"
                aria-busy={!currentTree}
                onKeyDownCapture={guardTreeAction}
                onKeyDown={handleTreeKeyDown}
                onContextMenuCapture={guardTreeAction}
                onClickCapture={event => {
                  mentions.click(event);
                  if (!event.defaultPrevented) guardTreeAction(event);
                }}
                data-files-tree
              >
                {rows.map((row) => (
                  <TreeItem key={row.path} row={row} active={row.path === activeTreePath}
                    status={row.kind === 'file' ? git?.files.get(row.path)
                      : git?.folders.has(row.path) ? changedFolder : undefined}
                    selected={row.path === (beside ? dockFiles?.current : activePath)} nodes={rowRefs}
                    preview={row.kind === 'file' && previewable?.has(row.path) ? previewRow : undefined}
                    review={row.kind === 'file' && git?.files.has(row.path) ? review : undefined}
                    mentions={prepareMention && row.kind === 'file' ? mentions : undefined}
                    onFocus={selectTreePath} onActivate={activateRow} onMenu={openRowMenu} />
                ))}
              </div>
            </>
          )}
        </div>
    </section>
  );
}

// Roving focus and viewer changes affect at most two rows. Keep the remaining
// icons and refs intact, including while the file filter is being edited.
const TreeItem = memo(function TreeItem({ row, active, selected, nodes, onFocus, onActivate, onMenu, mentions, status, review, preview }: {
  status?: FileGitBadge;
  preview?: (path: string, anchor: HTMLElement) => void;
  review?: (path: string, anchor: HTMLElement) => void;
  mentions?: ReturnType<typeof useFileMention>;
  row: FileTreeRow;
  active: boolean;
  selected: boolean;
  nodes: RefObject<Map<string, HTMLDivElement>>;
  onFocus: (path: string) => void;
  onActivate: (row: FileTreeRow) => void;
  onMenu: (event: ReactMouseEvent<HTMLDivElement> | ReactKeyboardEvent<HTMLDivElement>, row: FileTreeRow) => void;
}) {
  const isDirectory = row.kind === 'directory';
  const keys = fileActionKeys(!!mentions, !!review);
  return (
    <div
      ref={(node) => {
        if (node) nodes.current.set(row.path, node);
        else nodes.current.delete(row.path);
      }}
      role="treeitem"
      aria-level={row.depth + 1}
      aria-expanded={isDirectory ? row.expanded : undefined}
      aria-selected={selected ? true : undefined}
      aria-label={status ? `${row.path}, ${status.label}` : row.path}
      tabIndex={active ? 0 : -1}
      className={`files-row${isDirectory ? ' is-dir' : ' is-file'}${
        active ? ' is-active' : ''
      }${selected ? ' is-open' : ''}`}
      style={{ paddingLeft: `${8 + row.depth * 13}px` }}
      data-tree-path={row.path}
      data-tree-kind={row.kind}
      data-tree-expanded={
        isDirectory ? (row.expanded ? 'true' : 'false') : undefined
      }
      aria-keyshortcuts={preview ? keys['aria-keyshortcuts'] + ' Alt+Enter' : keys['aria-keyshortcuts']}
      aria-description={preview ? keys['aria-description'] + ' Alt+Enter previews beside chat.' : keys['aria-description']}
      onPointerDown={mentions && ((event) => {
        if (!(event.target as Element).closest('[data-files-review],[data-files-preview]')) mentions.start(event, row.path);
      })}
      onKeyDown={(event) => {
        if (preview && event.key === 'Enter' && event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
            !event.defaultPrevented && !event.getModifierState('AltGraph') && !event.nativeEvent.isComposing &&
            event.nativeEvent.keyCode !== 229 && event.currentTarget === document.activeElement) {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat) preview(row.path, event.currentTarget);
          return;
        }
        if (fileActionsKey(event) && !event.defaultPrevented &&
            !event.nativeEvent.isComposing && event.nativeEvent.keyCode !== 229) {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat) onMenu(event, row);
          return;
        }
        mentions?.key(event, row.path);
      }}
      onFocus={() => onFocus(row.path)}
      onClick={(event) => {
        if ((event.target as Element).closest('[data-files-preview]')) {
          if (event.button === 0 && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey)
            preview?.(row.path, event.currentTarget);
        } else if (review && (event.target as Element).closest('[data-files-review]')) review(row.path, event.currentTarget);
        else onActivate(row);
      }}
      onContextMenu={(event) => onMenu(event, row)}
    >
      <span className="files-row-chevron" aria-hidden="true">
        {isDirectory && (
          <ChevronRight
            size={13}
            strokeWidth={1.8}
            className={row.expanded ? 'is-open' : undefined}
          />
        )}
      </span>
      <span className="files-row-icon" aria-hidden="true">
        {isDirectory ? (
          row.expanded ? (
            <FolderOpen size={14} strokeWidth={1.6} />
          ) : (
            <Folder size={14} strokeWidth={1.6} />
          )
        ) : (
          <FileText size={13} strokeWidth={1.6} />
        )}
      </span>
      <span className="files-row-name">{row.name}</span>
      {preview && <span className="files-row-preview" aria-hidden="true" data-files-preview=""
        title="Preview beside chat · Alt+Enter"><Eye size={13} /></span>}
      {status && <span className="files-git-mark" aria-hidden="true" data-git={status.tone}
        data-files-review={review ? '' : undefined}
        title={review ? status.label + ' · Review uncommitted change' : status.label}>{status.mark}</span>}
    </div>
  );
});
