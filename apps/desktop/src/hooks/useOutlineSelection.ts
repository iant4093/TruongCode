import { useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type PointerEvent, type RefObject } from 'react';
import { optionInView, visibleOptionAtEdge } from '../lib/optionVisibility';

interface Choice<T> {
  index: number;
  row: T;
  manual?: boolean;
}

/** Only the filter can activate a keyboard choice. A new filter or a fresh
 * open can seed the first row. Neither scrolling nor a late render can. */
export function useOutlineSelection<T extends object>(
  active: boolean, panel: RefObject<HTMLDivElement | null>, rows: readonly T[], query: string,
  choose: (row: T) => void,
) {
  const list = useRef<HTMLDivElement>(null);
  const composing = useRef(false);
  const pressed = useRef<(Choice<T> & { node: HTMLElement; box: DOMRect }) | null>(null);
  // undefined seeds the first choice, null waits for deliberate reselection.
  const [choice, setChoice] = useState<Choice<T> | null>();
  const index = choice === undefined ? 0 : choice?.index ?? -1;
  const selected = active && rows[index] && (!choice || choice.row === rows[index]) ? index : -1;

  function reset() {
    pressed.current = null;
    setChoice(undefined);
  }
  function clear() {
    pressed.current = null;
    setChoice(null);
  }
  function visible() {
    const item = list.current?.querySelector<HTMLElement>('[aria-selected="true"]');
    return selected >= 0 && item?.dataset.choiceIndex === String(selected) && optionInView(item, true, panel.current);
  }

  // Remap only across an intentional edit in this same filter. The
  // underlying objects distinguish duplicate names, locations and titles.
  // Changes to the document itself still require an exact positional match.
  function refine(nextRows: () => readonly T[]) {
    pressed.current = null;
    if (!choice?.manual) return reset();
    if (!visible()) return clear();
    const index = nextRows().indexOf(choice.row);
    setChoice(index < 0 ? undefined : { ...choice, index });
  }

  useLayoutEffect(() => {
    if (!active) {
      composing.current = false;
      return reset();
    }
    if (choice && selected < 0) return clear();
    if (choice === undefined && selected >= 0) setChoice({ index: selected, row: rows[selected] });
  }, [active, choice, selected, rows]);

  useLayoutEffect(() => {
    const container = panel.current;
    const box = list.current;
    if (!active || !container || !box) return;
    box.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
    const check = () => {
      pressed.current = null;
      if (selected >= 0 && !visible()) setChoice(null);
    };
    const resize = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(check);
    resize?.observe(container);
    resize?.observe(box);
    box.addEventListener('scroll', check);
    container.addEventListener('scroll', check);
    window.addEventListener('resize', check);
    window.addEventListener('blur', clear);
    return () => {
      resize?.disconnect();
      box.removeEventListener('scroll', check);
      container.removeEventListener('scroll', check);
      window.removeEventListener('resize', check);
      window.removeEventListener('blur', clear);
      pressed.current = null;
    };
  }, [active, panel, rows, selected]);

  function keyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (!active || !rows.length || composing.current || event.nativeEvent.isComposing || event.keyCode === 229 ||
        event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
        event.getModifierState('AltGraph') ||
        document.activeElement !== event.currentTarget || event.currentTarget.value !== query) return;
    const { key } = event;
    const page = key === 'PageDown' || key === 'PageUp';
    let next: number;
    if (key === 'ArrowDown' || key === 'ArrowUp' || page) {
      const step = key === 'ArrowDown' || key === 'PageDown' ? 1 : -1;
      if (!visible()) {
        next = visibleOptionAtEdge(list.current, step, undefined, panel.current);
        if (next < 0) next = step === 1 ? 0 : rows.length - 1;
      } else next = page ? Math.max(0, Math.min(rows.length - 1, selected + 8 * step))
        : (selected + step + rows.length) % rows.length;
    } else if (!query && (key === 'Home' || key === 'End')) {
      next = key === 'Home' ? 0 : rows.length - 1;
    } else if (key === 'Enter') {
      event.preventDefault();
      event.stopPropagation();
      if (!visible()) clear();
      else if (!event.repeat) choose(rows[selected]);
      return;
    } else return;
    event.preventDefault();
    event.stopPropagation();
    pressed.current = null;
    setChoice({ index: next, row: rows[next], manual: true });
  }

  function option(index: number) {
    const row = rows[index];
    return {
      'aria-selected': selected === index,
      'data-choice-index': index,
      onPointerDown(event: PointerEvent<HTMLDivElement>) {
        const node = event.currentTarget;
        pressed.current = event.button === 0 ? { row, index, node, box: node.getBoundingClientRect() } : null;
      },
      onPointerCancel() { pressed.current = null; },
      onMouseDown(event: MouseEvent<HTMLDivElement>) { event.preventDefault(); },
      onClick(event: MouseEvent<HTMLDivElement>) {
        const press = pressed.current;
        pressed.current = null;
        const node = event.currentTarget;
        if (!active || !list.current?.contains(node) || !panel.current || document.hidden ||
            node.closest('[hidden],[inert],[aria-hidden="true"]')) return;
        if (event.detail) {
          if (!press || press.row !== row || press.index !== index || press.node !== node) return;
          const box = node.getBoundingClientRect();
          if (Math.abs(box.top - press.box.top) > 1 || Math.abs(box.left - press.box.left) > 1) return;
          // Allow a deliberate click on the visible portion of a wrapped row.
          if (![box, list.current.getBoundingClientRect(), panel.current.getBoundingClientRect()].every(area =>
            event.clientX >= area.left - 1 && event.clientX <= area.right + 1 &&
            event.clientY >= area.top - 1 && event.clientY <= area.bottom + 1)) return;
        } else if (!optionInView(node, false, panel.current)) return;
        choose(row);
      },
    };
  }

  return { selected, list, refine, option, field: {
    'aria-keyshortcuts': 'ArrowUp ArrowDown PageUp PageDown Enter' + (query ? '' : ' Home End'),
    onKeyDown: keyDown,
    onCompositionStart: () => { composing.current = true; pressed.current = null; },
    onCompositionEnd: () => { composing.current = false; },
    onBlur: () => { composing.current = false; clear(); },
  } };
}
