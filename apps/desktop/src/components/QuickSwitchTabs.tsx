import { useLayoutEffect, useRef, type KeyboardEvent } from 'react';
import { QUICK_SCOPES, SCOPE_LABELS, type QuickScope } from '../lib/quickSwitch';

export const QUICK_RESULTS = 'quick-switch-results';
export const quickScopeId = (scope: QuickScope) => 'quick-switch-' + scope;

export const SCOPE_KEYS = 'Control+Tab Control+Shift+Tab';

export function QuickSwitchTabs({ selected, choose, cycle }: {
  selected: QuickScope;
  cycle: boolean;
  choose: (scope: QuickScope) => void;
}) {
  const list = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    list.current?.querySelector<HTMLElement>('[aria-selected=true]')?.scrollIntoView?.({
      block: 'nearest', inline: 'nearest',
    });
  }, [selected]);

  // Manual activation keeps arrow-key exploration from showing archived
  // titles. Enter / Space returns focus to the same search field.
  function navigate(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const { key } = event;
    if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey ||
        event.nativeEvent.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) {
      if (key === 'Enter' || key === ' ') event.preventDefault();
      return;
    }
    if (key === 'Enter' || key === ' ') {
      event.preventDefault();
      if (!event.repeat) choose(QUICK_SCOPES[index]!);
      return;
    }
    if (key !== 'ArrowLeft' && key !== 'ArrowRight' && key !== 'Home' && key !== 'End') return;
    event.preventDefault();
    const length = QUICK_SCOPES.length;
    const rtl = getComputedStyle(event.currentTarget).direction === 'rtl';
    const step = (key === 'ArrowRight') !== rtl ? 1 : -1;
    const next = key === 'Home' ? 0 : key === 'End' ? length - 1 : (index + length + step) % length;
    list.current?.querySelectorAll<HTMLButtonElement>('[role=tab]')[next]?.focus();
  }

  return (
    <div ref={list} role="tablist" aria-label="Search in" className="quick-switch-tabs"
      aria-keyshortcuts={cycle ? SCOPE_KEYS : undefined}
      title={cycle ? 'Ctrl+Tab and Ctrl+Shift+Tab switch search scopes. Select Archived separately.' : undefined}>
      {QUICK_SCOPES.map((scope, i) => (
        <button key={scope} type="button" role="tab" id={quickScopeId(scope)} aria-controls={QUICK_RESULTS}
          aria-selected={selected === scope} tabIndex={selected === scope ? 0 : -1}
          onMouseDown={(event) => event.preventDefault()}
          onClick={() => choose(scope)}
          onKeyDown={(event) => navigate(event, i)}>
          {SCOPE_LABELS[scope]}
        </button>
      ))}
    </div>
  );
}
