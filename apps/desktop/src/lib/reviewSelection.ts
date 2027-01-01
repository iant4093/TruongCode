import { useLayoutEffect, type RefObject } from 'react';
import { Copy, TextSelect } from 'lucide-react';
import { getContextMenuRequest, hideContextMenu, showContextMenu } from '../components/ContextMenu';
import { copyToClipboard } from './clipboard';
import { pointFromElement } from './fieldEdit';
import { copyReviewPassage, registerReviewPaletteSelection } from './messageQuotesDom';
import { reviewTextSelection } from './reviewKeys';
import { emitToast } from './toastBus';
import { watchVisibility, windowVisible } from './visibility';

type Side = 'old' | 'new';
const content = '.review-diff > .diff-view, .review-diff > .diff-raw';
const cells = '.diff-text, .diff-hunk-head, .diff-nonl, .diff-raw';
const editing = 'input, textarea, select, [contenteditable]';
const excluded = editing + ', [data-review-comment-ui]';

function sideAt(node: Node | null): Side | undefined {
  const element = node instanceof Element ? node : node?.parentElement;
  const side = element?.closest<HTMLElement>('[data-review-column]')?.dataset.reviewColumn;
  return side === 'old' || side === 'new' ? side : undefined;
}

function paletteEndpoint(node: Node, body: HTMLElement) {
  const element = node instanceof Element ? node : node.parentElement;
  const cell = element?.closest<HTMLElement>(cells);
  if (!cell || !body.contains(cell)) return;
  const { reviewOldLine, reviewNewLine, reviewColumn } = cell.dataset;
  return () => body.contains(cell) && cell.contains(node) &&
    cell.dataset.reviewOldLine === reviewOldLine && cell.dataset.reviewNewLine === reviewNewLine &&
    cell.dataset.reviewColumn === reviewColumn && !cell.closest('[data-review-comment-ui], [inert], [hidden]') &&
    cell.checkVisibility?.({ checkVisibilityCSS: true }) !== false;
}

/** A range in one mounted diff, separate from the raw Copy patch action.
 * Its endpoints are code, never gutters or embedded note editors. */
export function selectReviewText(pane: HTMLElement, side?: Side) {
  const body = pane.querySelector<HTMLElement>(content);
  const selection = pane.ownerDocument.getSelection();
  if (!body || !selection || !pane.isConnected || body.closest('[hidden], [inert], [aria-hidden="true"]')) return false;
  let first: HTMLElement = body;
  let last: HTMLElement = body;
  if (!body.classList.contains('diff-raw')) {
    let selector = cells;
    if (body.dataset.reviewLayout === 'split') {
      side ??= body.querySelector('.diff-text[data-review-column="new"]') ? 'new' : 'old';
      selector = ':is(.diff-text, .diff-nonl)[data-review-column="' + side + '"]';
    }
    const lines = body.querySelectorAll<HTMLElement>(selector);
    if (!lines.length) return false;
    first = lines[0];
    last = lines[lines.length - 1];
    if (side) body.dataset.selecting = side;
  }
  selection.setBaseAndExtent(first, 0, last, last.childNodes.length);
  return !selection.isCollapsed;
}

function snapshot(pane: HTMLElement) {
  const selection = reviewTextSelection(pane);
  if (!selection) return;
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  if (!anchorNode || !focusNode) return;
  for (const node of [anchorNode, focusNode]) {
    const element = node instanceof Element ? node : node.parentElement;
    if (!element?.closest(cells)) return;
  }
  return {
    side: sideAt(anchorNode),
    same: () => selection.anchorNode === anchorNode && selection.anchorOffset === anchorOffset &&
      selection.focusNode === focusNode && selection.focusOffset === focusOffset &&
      pane.contains(anchorNode) && pane.contains(focusNode),
    text: () => copyReviewPassage(selection.getRangeAt(0)),
    restore() {
      if (selection.isCollapsed && pane.contains(anchorNode) && pane.contains(focusNode)) {
        try { selection.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset); }
        catch { /* The range changed while focusing a menu item. */ }
      }
    },
  };
}

export function useReviewSelection(ref: RefObject<HTMLElement | null>, owner: symbol, ready: boolean, split: boolean) {
  useLayoutEffect(() => {
    const pane = ref.current;
    if (!pane) return;
    const doc = pane.ownerDocument;
    const body = pane.querySelector<HTMLElement>(content);
    let active = true;
    let menu = 0;
    let pressed = false;
    let column: Side | undefined;
    let all: ReturnType<typeof snapshot>;
    let generation = 0;
    const owns = (node: EventTarget | null): node is Element =>
      node instanceof Element && pane.contains(node) && !node.closest(excluded);
    const available = () => active && ready && !!body && pane.isConnected && ref.current === pane &&
      body === pane.querySelector(content) && windowVisible() && doc.hasFocus() &&
      !body.closest('[hidden], [inert], [aria-hidden="true"]') &&
      !getContextMenuRequest() && !doc.querySelector('[aria-modal="true"], dialog[open]') &&
      getComputedStyle(body).visibility === 'visible' && body.getBoundingClientRect().height > 0;
    const release = () => {
      all = undefined;
      body?.removeAttribute('data-review-select-all');
    };
    const clear = () => {
      generation++;
      if (all?.same()) doc.getSelection()?.removeAllRanges();
      release();
      column = undefined;
      pressed = false;
      if (getContextMenuRequest()?.id === menu) hideContextMenu();
      menu = 0;
    };
    const unregister = registerReviewPaletteSelection(pane, () => {
      if (!body || doc.activeElement !== pane || pressed || !available()) return;
      const saved = snapshot(pane);
      if (!saved) return;
      const range = doc.getSelection()!.getRangeAt(0).cloneRange();
      const { startContainer, startOffset, endContainer, endOffset } = range;
      const side = sideAt(startContainer);
      if (split && (!side || sideAt(endContainer) !== side)) return;
      const from = paletteEndpoint(startContainer, body);
      const to = paletteEndpoint(endContainer, body);
      if (!from?.() || !to?.()) return;
      const path = pane.dataset.reviewPath;
      const { reviewOldPath, reviewNewPath } = body.dataset;
      const text = copyReviewPassage(range);
      if (!text) return;
      const full = all?.same();
      const ticket = ++generation;
      return () => {
        if (ticket !== generation) return;
        generation++;
        // A live Range can slide to a different token as syntax, a note
        // or the diff changes. Never restore it on text equality alone.
        if (doc.activeElement !== pane || !doc.getSelection()?.isCollapsed || pressed || !available() ||
            pane.dataset.reviewPath !== path || range.startContainer !== startContainer ||
            range.startOffset !== startOffset || range.endContainer !== endContainer || range.endOffset !== endOffset ||
            !from() || !to() || body.dataset.reviewOldPath !== reviewOldPath || body.dataset.reviewNewPath !== reviewNewPath ||
            copyReviewPassage(range) !== text) return;
        saved.restore();
        if (!saved.same()) return;
        if (side) body.dataset.selecting = side;
        if (full) {
          all = saved;
          body.setAttribute('data-review-select-all', '');
        }
      };
    });
    const side = (target: Node) => split ? sideAt(target) ?? snapshot(pane)?.side ?? column : undefined;
    const select = (chosen?: Side) => {
      if (!available() || !owns(doc.activeElement)) return;
      release();
      all = selectReviewText(pane, chosen) ? snapshot(pane) : undefined;
      if (all) body?.setAttribute('data-review-select-all', '');
    };
    const changed = () => { if (all && !all.same()) release(); };
    const down = (event: MouseEvent) => {
      if (!event.isTrusted) return;
      pressed = true;
      if (!(event.target instanceof Element) || !pane.contains(event.target)) return;
      if (event.button === 0) {
        // The native range spans the excluded thread. A fresh press here
        // must start note selection, not drag the surrounding code.
        if (event.target.closest('[data-review-comment-ui]') && all?.same()) doc.getSelection()?.removeAllRanges();
        release();
      }
      if (!owns(event.target)) return;
      column = sideAt(event.target);
      if (event.button === 2) {
        const selection = snapshot(pane);
        if (selection) event.preventDefault();
        if (body && selection?.side) body.dataset.selecting = selection.side;
      }
    };
    const up = () => { pressed = false; };
    // The generic menu dismisses on modified keys. Run the same visible
    // command before focus falls through to BODY and selects the whole chat.
    const focusedMenu = () => getContextMenuRequest()?.id === menu &&
      doc.activeElement?.closest<HTMLElement>('[data-context-menu="review-selection"]');
    const menuKey = (event: KeyboardEvent) => {
      if (!menu || event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey ||
          event.shiftKey || event.ctrlKey === event.metaKey || event.getModifierState('AltGraph') ||
          event.target !== doc.activeElement) return;
      const root = focusedMenu();
      if (!root) return;
      // The modifier arrives as a separate keydown before the letter.
      // Wait for that letter and leave every other chord to the shell.
      if (event.key === 'Meta' || event.key === 'Control') {
        if (event.isTrusted) event.stopPropagation();
        return;
      }
      const key = event.key.toLowerCase();
      if (key !== 'a' && key !== 'c') return;
      event.preventDefault();
      event.stopPropagation();
      if (event.isTrusted && !event.repeat) root.querySelector<HTMLButtonElement>(
        key === 'a' ? '[data-menu-item="review-select-all"]' : '[data-menu-item="review-copy"]')?.click();
    };
    // WebView Edit > Select All may deliver selectstart on BODY without a
    // keydown. Never intercept an ordinary drag or another pane's editing.
    const nativeSelect = (event: Event) => {
      if (pressed || !event.isTrusted || event.defaultPrevented || !event.cancelable || event.target !== doc.body) return;
      const root = focusedMenu();
      if (root) {
        event.preventDefault();
        root.querySelector<HTMLButtonElement>('[data-menu-item="review-select-all"]')?.click();
        return;
      }
      if (!owns(doc.activeElement)) return;
      event.preventDefault();
      select(side(doc.activeElement));
    };
    const copy = (event: ClipboardEvent) => {
      // Chromium can keep the same range while focus moves to a toolbar
      // button. Continue filtering that range until a new selection owns Copy.
      if (!event.isTrusted || !event.cancelable || event.defaultPrevented || !event.clipboardData ||
          doc.activeElement?.closest(editing)) return;
      let selected = all?.same() ? all : undefined;
      if (!selected) {
        // Preserve native drags and the split viewer's existing copy rules.
        // A unified drag across a saved note includes its body and buttons.
        if (split) return;
        const range = reviewTextSelection(pane)?.getRangeAt(0);
        if (!range || !Array.from(pane.querySelectorAll('.review-comment-thread'))
          .some(thread => range.intersectsNode(thread))) return;
        selected = snapshot(pane);
        if (!selected) return;
      }
      event.preventDefault();
      if (!available()) return;
      const text = selected.text();
      if (text) event.clipboardData.setData('text/plain', text);
    };
    function open(target: Element, point: { x: number; y: number }) {
      if (!pane || !available()) return;
      const anchor = doc.activeElement instanceof HTMLElement && owns(doc.activeElement) ? doc.activeElement : pane;
      const chosen = side(target);
      const selection = snapshot(pane);
      const value = selection && selection.side === chosen ? selection.text() : '';
      const focusItem = (item: HTMLElement, options?: FocusOptions) => {
        const keep = selection?.same();
        item.focus(options);
        if (keep && doc.activeElement === item) selection?.restore();
      };
      const current = () => menu === id && available() && pane.contains(target);
      const focus = () => { if (current()) focusItem(anchor, { preventScroll: true }); };
      const dispatch = () => doc.activeElement?.closest('[data-context-menu]')?.id === 'review-selection-menu' && current();
      const id = menu = showContextMenu({
        ...point, anchor, label: 'Diff actions', menuId: 'review-selection-menu', testId: 'review-selection',
        width: 190, estimatedHeight: 88, restoreFocus: focus, focusItem,
        sections: [{ id: 'diff', items: [
          { id: 'review-copy', label: 'Copy', icon: Copy, enabled: !!value, onSelect: async () => {
            if (!value || !selection?.same() || !dispatch()) return;
            focus();
            const valid = (area?: HTMLTextAreaElement) => current() && doc.activeElement === (area ?? anchor) &&
              (!!area || (selection.same() && selection.text() === value));
            const ok = await copyToClipboard(value, valid, anchor, { exact: true });
            if (!ok && valid()) emitToast('error', 'Could not copy the selected text.');
          } },
          { id: 'review-select-all', label: 'Select all', icon: TextSelect, enabled: true,
            description: chosen ? 'Select this diff column' : 'Select the displayed diff', onSelect: () => {
              if (!dispatch()) return;
              focus();
              if (current()) select(chosen);
            } },
        ] }],
      });
    }
    const context = (event: MouseEvent) => {
      if (event.defaultPrevented || !owns(event.target) || !body?.contains(event.target)) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.isTrusted) open(event.target, event.clientX || event.clientY
        ? { x: event.clientX, y: event.clientY } : pointFromElement(event.target));
    };
    const key = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey ||
          event.getModifierState('AltGraph') || event.target !== doc.activeElement || !owns(event.target)) return;
      const selectAll = !event.shiftKey && event.ctrlKey !== event.metaKey && event.key.toLowerCase() === 'a';
      const actions = !event.ctrlKey && !event.metaKey &&
        ((event.key === 'ContextMenu' && !event.shiftKey) || (event.key === 'F10' && event.shiftKey));
      if (!selectAll && !actions) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat || !event.isTrusted) return;
      if (selectAll) select(side(event.target));
      else open(event.target, pointFromElement(event.target));
    };
    const stop = watchVisibility(clear);
    pane.addEventListener('keydown', key);
    pane.addEventListener('contextmenu', context);
    window.addEventListener('keydown', menuKey, true);
    doc.addEventListener('mousedown', down, true);
    window.addEventListener('mouseup', up, true);
    window.addEventListener('pointercancel', up, true);
    window.addEventListener('blur', clear);
    doc.addEventListener('selectionchange', changed);
    doc.addEventListener('selectstart', nativeSelect);
    doc.addEventListener('copy', copy, true);
    return () => {
      active = false;
      unregister();
      clear();
      stop();
      pane.removeEventListener('keydown', key);
      pane.removeEventListener('contextmenu', context);
      window.removeEventListener('keydown', menuKey, true);
      doc.removeEventListener('mousedown', down, true);
      window.removeEventListener('mouseup', up, true);
      window.removeEventListener('pointercancel', up, true);
      window.removeEventListener('blur', clear);
      doc.removeEventListener('selectionchange', changed);
      doc.removeEventListener('selectstart', nativeSelect);
      doc.removeEventListener('copy', copy, true);
    };
  }, [ref, owner, ready, split]);
}
