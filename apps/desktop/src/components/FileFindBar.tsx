import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ChevronDown, ChevronUp, Search, X } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import { splitFileLines } from '../lib/files';
import { searchFile, type FileFindPosition } from '../lib/fileSearch';
import type { SourceFind } from '../lib/fileFindMemory';
import { indexMarkdown, type MarkdownIndex } from '../lib/markdownFind';
import { indexMermaid, type MermaidSurface } from '../lib/mermaidFind';
import { officePosition, type OfficeIndex } from '../lib/officeFind';
import { indexTable, tablePosition, type TableFindScope } from '../lib/tableFind';
import { stepFindIndex } from '../lib/find';
import {
  ariaKeyshortcuts, detectMacPlatform, effectiveKeymap, fixedShortcutLabel, formatChord,
  matchesFixedFindNext, matchesFixedFindPrevious, resolveKeymapAction, type EffectiveKeymap,
} from '../lib/keymap';
import type { FileTabControls } from './FileTabsBar';
import { FindPositionInput } from './FindPositionInput';

type Preview = () => HTMLElement | null;
type DockedSource = { keymap: EffectiveKeymap; text: Preview; current: () => boolean };

/** One document view owns its query. Source searches original lines.
 * Preview searches rendered Markdown, HTML Reader, diagram labels, Office text or all filtered table pages. */
export function useFileFind(
  file: WorkspaceFileContent | null, controls?: FileTabControls | DockedSource, preview?: Preview, office?: OfficeIndex | null,
  table?: TableFindScope | null, diagram?: MermaidSurface | null,
  canJump?: () => boolean,
  source?: SourceFind,
) {
  const dock = controls && 'text' in controls ? controls : undefined;
  const tabs = controls && 'tabs' in controls ? controls : undefined;
  const isMac = dock?.keymap.isMac ?? tabs?.isMac ?? detectMacPlatform();
  const bindings = useMemo(() => dock?.keymap ?? effectiveKeymap(tabs?.overrides ?? {}, isMac),
    [dock?.keymap, tabs?.overrides, isMac]);
  const shortcut = bindings.bindings.findInSession;
  const trigger = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const restore = useRef<HTMLElement | null>(null);
  const rendered = !!preview;
  // Moving a neighboring tab must not dismiss Find in the same preview.
  const { workspace, root, active } = tabs?.tabs ?? {};
  const docked = !!dock;
  const owner = useMemo(() => (rendered || docked) && file ? { file, workspace, root, active, diagram } : null,
    [rendered, docked, file, workspace, root, active, diagram]);
  const [search, setSearch] = useState<{
    path: string; query: string; owner: typeof owner; source?: SourceFind; restored?: number;
  } | null>(null);
  const open = !!file && search?.path === file.path && search.owner === owner && search.source === source;
  const query = open ? search.query : '';
  const priorSelection = useRef<{ root: HTMLElement; anchor: Node; start: number; focus: Node; end: number } | null>(null);
  const latest = useRef(preview);
  latest.current = preview ?? dock?.text;
  const [snapshot, setSnapshot] = useState<{ owner: typeof owner; index: MarkdownIndex } | null>(null);
  const checkIndex = useRef<((candidate: MarkdownIndex) => boolean) | null>(null);
  const tableSource = query ? table : null;
  const tableIndex = useMemo(() => tableSource ? indexTable(tableSource) : null, [tableSource]);
  const indexing = rendered && owner && !office && !table && query ? owner : null;
  useLayoutEffect(() => {
    if (indexing?.diagram) {
      const surface = indexing.diagram;
      setSnapshot(surface.root.parentElement === latest.current?.()
        ? { owner: indexing, index: indexMermaid(surface) } : null);
      return;
    }
    const body = indexing && latest.current?.()?.querySelector<HTMLElement>('.md-body');
    if (!body) {
      setSnapshot(null);
      return;
    }
    // The highlighter can replace code nodes asynchronously. Re-index those
    // nodes, preserving the occurrence if the visible text did not change.
    let index: MarkdownIndex | undefined;
    const rebuild = () => {
      if (body.parentElement !== latest.current?.() || !body.isConnected) {
        setSnapshot(null);
        return;
      }
      index = indexMarkdown(body, index);
      setSnapshot({ owner: indexing, index });
    };
    rebuild();
    const observer = new MutationObserver(rebuild);
    observer.observe(body, { childList: true, subtree: true, characterData: true,
      attributes: true, attributeFilter: ['hidden', 'aria-hidden', 'inert', 'class', 'style', 'open'] });
    // A pointer can land between a DOM replacement and the next React commit.
    checkIndex.current = candidate => {
      if (observer.takeRecords().length) rebuild();
      return body.isConnected && body.parentElement === latest.current?.() && index === candidate;
    };
    return () => {
      observer.disconnect();
      checkIndex.current = null;
    };
  }, [indexing]);
  const index = owner && snapshot?.owner === owner ? snapshot.index : null;
  const lines = tableIndex?.lines ?? office?.lines ?? index?.lines;
  const content = file?.content;
  const hits = useMemo(() => {
    if (!query) return null;
    if (rendered) return lines ? searchFile(lines, query) : null;
    return content !== undefined ? searchFile(splitFileLines(content), query) : null;
  }, [content, lines, query, rendered]);
  const [cursor, setCursor] = useState<FileFindPosition | null>(null);
  const restored = open && !cursor ? search.restored : undefined;
  const passive = restored !== undefined;
  const current = cursor?.hits === hits ? cursor.current : passive && hits?.at(restored) ? restored : 0;
  const position = useMemo(() => hits?.count ? { hits, current, passive } : null, [hits, current, passive, cursor]);
  // A same-path refresh can legitimately keep the query and its packed hits.
  // It must never re-target an unfinished jump, even with identical text.
  const jumpOwner = useMemo(() => Symbol(), [file, workspace, root, active, position, index, office, tableIndex]);
  const markdown = useMemo(() => index && position ? { index, ...position } : null, [index, position]);

  const officeMatch = useMemo(() => office && position ? officePosition(office, position) : null, [office, position]);
  const tableMatch = useMemo(() => tableIndex && position ? tablePosition(tableIndex, position) : null,
    [tableIndex, position]);
  const dismiss = useCallback(() => {
    source?.forget();
    setSearch(null);
  }, [source]);

  const checkSource = useRef(canJump);
  checkSource.current = canJump;
  useLayoutEffect(() => {
    if (!source || !file) return;
    let disposed = false;
    void source.restore().then(saved => {
      if (disposed || !saved || !checkSource.current?.() || !trigger.current?.isConnected ||
          trigger.current.closest('[inert],[hidden],[aria-hidden="true"]')) return;
      setSearch(previous => previous ?? { path: file.path, query: saved.query, owner, source, restored: saved.occurrence });
    });
    return () => { disposed = true; };
  }, [file, owner, source]);
  useLayoutEffect(() => {
    if (open) source?.remember(query, current);
  }, [source, open, query, current]);

  function focusInput(select = false) {
    const region = latest.current?.();
    const selection = region?.ownerDocument.getSelection();
    // Focusing a native input can collapse the document's text selection.
    // Restore only a real selection inside this same, still-mounted preview.
    const saved = selection?.anchorNode && selection.focusNode && !selection.isCollapsed &&
      region?.contains(selection.anchorNode) && region.contains(selection.focusNode) ? {
        root: region, anchor: selection.anchorNode, start: selection.anchorOffset,
        focus: selection.focusNode, end: selection.focusOffset,
      } : null;
    if (!select) priorSelection.current = saved;
    input.current?.focus({ preventScroll: true });
    if (select) input.current?.select();
    if (saved && selection?.isCollapsed && region?.isConnected && latest.current?.() === region &&
        region.contains(saved.anchor) && region.contains(saved.focus)) {
      selection.setBaseAndExtent(saved.anchor, saved.start, saved.focus, saved.end);
    }
  }

  useLayoutEffect(() => {
    if (!open) {
      restore.current = null;
      priorSelection.current = null;
      setSearch(null);
      setCursor(null);
      return;
    }
    if (passive || (dock && !dock.current())) return;
    focusInput();
    const region = priorSelection.current?.root;
    if (!region) return;
    const abandon = () => { priorSelection.current = null; };
    // The dock lives beside the composer and other searches. Leaving it
    // must relinquish its range, even if the user later returns to Find.
    const leave = (event: Event) => {
      if (!(event.target instanceof Element) || (!trigger.current?.contains(event.target) &&
          event.target.closest('.file-find-bar') !== input.current?.closest('.file-find-bar'))) abandon();
    };
    if (docked) {
      document.addEventListener('focusin', leave, true);
      document.addEventListener('pointerdown', leave, true);
    }
    region.addEventListener('pointerdown', abandon);
    region.addEventListener('focusin', abandon);
    // HTML Reader is static. If the actual article changes while focus is
    // in Find, its previous selection is no longer available for restoration.
    const article = region.hasAttribute('data-html-reader') && region.querySelector('.md-body');
    const changes = article ? new MutationObserver(abandon) : null;
    if (article) changes?.observe(article, { childList: true, subtree: true, characterData: true });
    return () => {
      changes?.disconnect();
      document.removeEventListener('focusin', leave, true);
      document.removeEventListener('pointerdown', leave, true);
      region.removeEventListener('pointerdown', abandon);
      region.removeEventListener('focusin', abandon);
    };
  }, [open]);

  function focus() {
    if (!file || (preview && !preview()) || (dock && !dock.current())) return;
    const active = document.activeElement;
    const host = trigger.current?.closest(docked ? '[data-source-snapshot]' : '.file-viewer-panel');
    if (open) {
      if (search.restored !== undefined && active instanceof HTMLElement && host?.contains(active) &&
          !active.closest('.file-find-bar')) restore.current = active;
      focusInput(true);
      return;
    }
    restore.current = active instanceof HTMLElement && (host?.contains(active) ||
      (docked && host?.closest('[data-workspace-dock]')?.querySelector('#dock-tab-files') === active))
      ? active : trigger.current;
    source?.forget();
    setSearch({ path: file.path, query: '', owner, source });
  }
  function keepSelection() {
    return docked || !!table || !!diagram || priorSelection.current?.root.hasAttribute('data-html-reader');
  }
  function close() {
    if (dock && !dock.current()) return;
    const saved = priorSelection.current;
    const selection = saved?.root.ownerDocument.getSelection();
    // Returning focus itself can collapse a still-intact document selection.
    // Don't revive an old range over a new selection made in the meantime.
    const unchanged = keepSelection() && saved && selection && selection.anchorNode === saved.anchor &&
      selection.anchorOffset === saved.start && selection.focusNode === saved.focus && selection.focusOffset === saved.end;
    const resume = saved && selection && (selection.isCollapsed || unchanged) && latest.current?.() === saved.root &&
      saved.root.ownerDocument.activeElement?.closest('.file-find-bar');
    dismiss();
    const anchor = restore.current;
    const target = anchor?.isConnected ? anchor : office ? preview?.()?.querySelector<HTMLElement>('.office-content') : null;
    // Closing from the row filter or sort header keeps its current focus.
    if ((!table || !latest.current?.()?.contains(document.activeElement)) &&
        (search?.restored === undefined || !!document.activeElement?.closest('.file-find-bar'))) {
      (target ?? trigger.current)?.focus({ preventScroll: true });
    }
    // WebKit and Chromium can also collapse the document selection while
    // typing in a search input. Restore it only on an explicit close and
    // only if interaction never moved back into the document.
    if (resume && selection.isCollapsed && latest.current?.() === saved.root &&
        saved.root.contains(saved.anchor) && saved.root.contains(saved.focus) &&
        saved.start <= (saved.anchor.nodeValue?.length ?? saved.anchor.childNodes.length) &&
        saved.end <= (saved.focus.nodeValue?.length ?? saved.focus.childNodes.length)) {
      selection.setBaseAndExtent(saved.anchor, saved.start, saved.focus, saved.end);
    }
  }
  function step(delta: -1 | 1) {
    if (!hits?.count || (preview && !preview()) || (dock && !dock.current())) return;
    if (document.activeElement?.closest('.file-find-bar .find-jump-control')) input.current?.focus({ preventScroll: true });
    setCursor((prev) => ({
      hits,
      current: stepFindIndex(prev?.hits === hits ? prev.current : current, hits.count, delta),
    }));
  }
  function jump(target: number) {
    if (!hits?.at(target) || (canJump && !canJump()) || (preview && !preview()) || (dock && !dock.current()) ||
        (index && checkIndex.current && !checkIndex.current(index))) return false;
    setCursor({ hits, current: target });
    return true;
  }
  // Called by the viewer's existing capture handler after IME, overlays and
  // editable tab shortcuts. A second Escape may close the viewer normally.
  function handleKey(event: KeyboardEvent) {
    if (!file || (dock && !dock.current())) return false;
    const start = resolveKeymapAction(event, bindings) === 'findInSession';
    if ((!start && !open) || (preview && !preview())) return false;
    if (start) focus();
    else if (event.key === 'Escape') {
      // Let the focused number field cancel its edit before closing Find.
      if (event.target instanceof Element && event.target.closest('.file-find-bar .find-jump-control')) return true;
      if (!event.repeat) close();
    }
    else if (matchesFixedFindNext(event, isMac)) step(1);
    else if (matchesFixedFindPrevious(event, isMac)) step(-1);
    else return false;
    event.preventDefault();
    event.stopPropagation();
    return true;
  }
  return {
    available: !!file, rendered, docked, trigger, open, input, isMac, query, current, position, handleKey, close, step,
    label: docked ? 'Find in source snapshot' : 'Find in file',
    total: hits?.count ?? 0, markdown, officeMatch, tableMatch, keepSelection, dismiss, jump, jumpOwner,
    partial: !!index?.partial || !!office?.preview.truncated || !!table?.partial,
    shortcut: shortcut[0] ? formatChord(shortcut[0], isMac) : '',
    ariaShortcut: ariaKeyshortcuts(shortcut, isMac),
    focus, toggle: open ? close : focus,
    change(query: string) {
      if ((preview && !preview()) || (dock && !dock.current())) return;
      setSearch((previous) => previous && { ...previous, query, restored: undefined });
      setCursor(null);
    },
  };
}

type FileFind = ReturnType<typeof useFileFind>;

export function FileFindButton({ find }: { find: FileFind }) {
  if (!find.available) return null;
  return (
    <button type="button" ref={find.trigger} className="icon-button file-find-toggle"
      aria-label={find.label} aria-expanded={find.open} aria-keyshortcuts={find.ariaShortcut}
      title={find.label + (find.shortcut ? ' (' + find.shortcut + ')' : '')}
      onMouseDown={(event) => { if (find.rendered || find.docked) event.preventDefault(); }}
      onClick={find.toggle}>
      <Search size={14} aria-hidden="true" />
    </button>
  );
}

export function FileFindBar({ find }: { find: FileFind }) {
  if (!find.open) return null;
  const { input, query, current, total, isMac } = find;
  const location = find.officeMatch?.label ?? find.tableMatch?.label;
  return (
    <div className="find-bar file-find-bar" role="search" aria-label={find.label}>
      <Search size={14} className="find-bar-icon" aria-hidden="true" />
      <input type="text" ref={input} className="find-input" aria-label={find.label} placeholder={find.label}
        spellCheck={false} autoComplete="off" autoCapitalize="none" autoCorrect="off"
        value={query} onChange={(event) => find.change(event.target.value)}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing || event.keyCode === 229 || event.key !== 'Enter' ||
              event.altKey || event.metaKey || event.ctrlKey) return;
          event.preventDefault();
          event.stopPropagation();
          find.step(event.shiftKey ? -1 : 1);
        }} />
      <FindPositionInput input={input} current={current} total={total} query={query} prompt="Type to search"
        owner={find.jumpOwner} jump={find.jump} title={location}>
        {location && <span className="sr-only">, {location}</span>}
        {query && find.partial && <span title="Search covers only the first part of this preview"
          aria-label="Search covers only the first part of this preview"> · partial</span>}
      </FindPositionInput>
      <span className="find-actions" onMouseDown={(event) => {
        // WebKit blurs to the document body on pointer activation. Keep
        // the field focused so closing can restore the document selection.
        if (find.keepSelection() && event.button === 0 && document.activeElement?.closest('.file-find-bar')) {
          event.preventDefault();
        }
      }}>
        <button type="button" className="find-button" aria-label="Previous match"
          title={'Previous match (' + fixedShortcutLabel('findPrevious', isMac) + ' / Shift+Enter)'}
          onClick={() => find.step(-1)} disabled={!total}>
          <ChevronUp size={14} aria-hidden="true" />
        </button>
        <button type="button" className="find-button" aria-label="Next match"
          title={'Next match (' + fixedShortcutLabel('findNext', isMac) + ' / Enter)'}
          onClick={() => find.step(1)} disabled={!total}>
          <ChevronDown size={14} aria-hidden="true" />
        </button>
        <button type="button" className="find-button find-close" aria-label="Close file search"
          title="Close file search (Esc)" onClick={find.close}>
          <X size={14} aria-hidden="true" />
        </button>
      </span>
    </div>
  );
}
