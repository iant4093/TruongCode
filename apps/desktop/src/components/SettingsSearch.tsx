import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Search } from 'lucide-react';
import type { InterfaceLayout } from '../lib/preferences';
import { chordFromEvent, detectMacPlatform } from '../lib/keymap';
import type { SettingsTabId } from '../lib/settings';
import { searchSettings, settingsTarget, type SettingHit } from '../lib/settingsSearch';
import { optionInView, visibleOptionAtEdge } from '../lib/optionVisibility';

// A host refresh can insert or remove a setting without changing the query.
// Keep both focus and the accessible ID attached to its static catalog entry.
function optionId(hit: SettingHit) {
  return 'settings-result-' + hit.tab + '-' + encodeURIComponent(hit.label);
}

function visibleSelection(list: HTMLElement, hit: SettingHit | undefined) {
  const row = list.querySelector('[role="option"][aria-selected="true"]');
  return hit && row?.id === optionId(hit) && optionInView(row, true);
}

export function SettingsSearch({ activeTab, onSelectTab, reveal, showLanguageServers, displayLayout }: {
  displayLayout?: InterfaceLayout;
  showLanguageServers?: boolean;
  activeTab: SettingsTabId;
  reveal?: SettingHit;
  onSelectTab: (tab: SettingsTabId) => void;
}) {
  const [query, setQuery] = useState('');
  const [focused, setFocused] = useState(false);
  const [choice, setChoice] = useState<SettingHit | null>(null);
  const [target, setTarget] = useState<SettingHit | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const display = displayLayout !== undefined;
  const mac = display && detectMacPlatform();
  const groups = searchSettings(query, showLanguageServers, displayLayout);
  const hits = groups.flat();
  const open = focused && query.trim().length > 0;
  const index = choice ? hits.indexOf(choice) : -1;
  const selected = hits[index];

  function changeQuery(value: string) {
    setQuery(value);
    setChoice(searchSettings(value, showLanguageServers, displayLayout)[0]?.[0] ?? null);
  }

  // Main settings uses the workbench's remappable Find action. The isolated
  // display window receives no keymap or chat state from the workbench.
  useEffect(() => {
    if (!display) return;
    const find = (event: KeyboardEvent) => {
      const field = input.current;
      if (!field || event.defaultPrevented || event.getModifierState('AltGraph') ||
          /^(Dead|Process|Unidentified|Compose)$/.test(event.key) || chordFromEvent(event, mac) !== 'Mod+F' ||
          document.hidden || document.querySelector('[aria-modal="true"], [role="menu"]') ||
          field.closest('[hidden], [inert]')) return;
      event.preventDefault();
      if (event.repeat) return;
      setTarget(null);
      field.focus();
      field.select();
    };
    window.addEventListener('keydown', find);
    return () => window.removeEventListener('keydown', find);
  }, [display, mac]);

  // Only the static result label follows a palette jump, never arbitrary
  // search text. Use the same highlight and focus path as the local picker.
  useEffect(() => {
    if (!reveal) return;
    changeQuery(reveal.label);
    setFocused(false);
    setTarget(reveal);
  }, [reveal]);

  useLayoutEffect(() => {
    if (choice && !selected) setChoice(null);
    const pane = list.current;
    if (!open || !selected || !pane) return;
    pane.querySelector('[aria-selected=true]')?.scrollIntoView?.({ block: 'nearest' });
    const check = () => {
      if (!visibleSelection(pane, selected)) setChoice(old => old === selected ? null : old);
    };
    const resize = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(check);
    resize?.observe(pane);
    pane.addEventListener('scroll', check);
    window.addEventListener('resize', check);
    return () => {
      resize?.disconnect();
      pane.removeEventListener('scroll', check);
      window.removeEventListener('resize', check);
    };
  }, [query, choice, selected, index, open]);

  useEffect(() => {
    if (!target) return;
    // The controlled tab may change on a later parent render. Keep the
    // pending destination briefly while the new panel is mounting.
    if (target.tab !== activeTab) {
      const expiry = window.setTimeout(() => setTarget(null), 500);
      return () => clearTimeout(expiry);
    }
    const panel = document.getElementById(display ? 'display-panel' : 'settings-panel-' + activeTab);
    if (!panel) return;
    const element = settingsTarget(panel, target.label);
    // Wait for SettingsView to reset the scroll position after a tab switch.
    const previousFocus = document.activeElement;
    const frame = requestAnimationFrame(() => {
      if (!panel.isConnected || document.querySelector('[aria-modal="true"]')) return;
      // A newer interaction (especially Find by key) owns its focus. Blurring
      // a capture field here would also send the next key to the workbench.
      const current = document.activeElement;
      if (current && current !== document.body && (current !== previousFocus || panel.contains(current))) return;
      panel.focus({ preventScroll: true });
      element.scrollIntoView?.({ block: 'center' });
      element.classList.add('settings-search-highlight');
    });
    const timer = window.setTimeout(() => setTarget(null), 2200);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      element.classList.remove('settings-search-highlight');
    };
  }, [target, activeTab, display]);

  function choose(hit: SettingHit) {
    changeQuery('');
    setTarget(hit);
    onSelectTab(hit.tab);
  }

  return (
    <div className="settings-search">
      <Search size={14} aria-hidden="true" />
      <input
        id="settings-search-input"
        ref={input}
        aria-keyshortcuts={display ? (mac ? 'Meta+F' : 'Control+F') : undefined}
        title={display ? 'Search settings · ' + (mac ? '⌘F' : 'Ctrl+F') : undefined}
        className="text-input"
        role="combobox"
        aria-label="Search settings"
        aria-expanded={open}
        aria-controls={open ? 'settings-search-options' : undefined}
        aria-activedescendant={open && selected ? optionId(selected) : undefined}
        aria-autocomplete="list"
        autoComplete="off"
        placeholder={display ? 'Search' : 'Search settings'}
        maxLength={160}
        value={query}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onChange={(event) => { changeQuery(event.target.value); setTarget(null); }}
        onKeyDown={(event) => {
          if (event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
          if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            if (query) changeQuery('');
            else event.currentTarget.blur();
          } else if (open && event.key === 'Enter') {
            event.preventDefault();
            const pane = list.current;
            if (!pane || event.repeat || document.activeElement !== event.currentTarget ||
                event.currentTarget.value !== query) return;
            if (selected && visibleSelection(pane, selected)) choose(selected);
            else setChoice(null);
          } else if (open && hits.length && ['ArrowDown', 'ArrowUp'].includes(event.key)) {
            event.preventDefault();
            const pane = list.current;
            if (!pane) return;
            const step = event.key === 'ArrowDown' ? 1 : -1;
            const next = visibleSelection(pane, selected)
              ? (index + step + hits.length) % hits.length : visibleOptionAtEdge(pane, step);
            setChoice(hits[next < 0 ? (step === 1 ? 0 : hits.length - 1) : next]);
          }
        }}
      />
      {open && (
        <div className="settings-search-options" ref={list} id="settings-search-options" role="listbox" aria-label="Matching settings">
          {!hits.length && <p role="status" className="muted">No matching settings</p>}
          {groups.map((group) => (
            <div key={group[0]!.tab} role="group" aria-label={group[0]!.group}>
              <div className="settings-search-group" aria-hidden="true">{group[0]!.group}</div>
              {group.map((hit) => (
                <div
                  key={hit.label}
                  role="option"
                  id={optionId(hit)}
                  data-choice-index={hits.indexOf(hit)}
                  aria-selected={hit === selected}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => choose(hit)}
                >{hit.label}</div>
              ))}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
