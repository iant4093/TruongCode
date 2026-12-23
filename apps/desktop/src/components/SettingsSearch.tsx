import { useEffect, useRef, useState } from 'react';
import { Search } from 'lucide-react';
import type { SettingsTabId } from '../lib/settings';
import { searchSettings, settingsTarget, type SettingHit } from '../lib/settingsSearch';

export function SettingsSearch({ activeTab, onSelectTab, reveal, showLanguageServers }: {
  showLanguageServers?: boolean;
  activeTab: SettingsTabId;
  reveal?: SettingHit;
  onSelectTab: (tab: SettingsTabId) => void;
}) {
  const [query, setQuery] = useState('');
  const [focused, setFocused] = useState(false);
  const [index, setIndex] = useState(0);
  const [target, setTarget] = useState<SettingHit | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const groups = searchSettings(query, showLanguageServers);
  const hits = groups.flat();
  const open = focused && query.trim().length > 0;
  const selected = hits[index];
  const optionId = (hit: SettingHit) => 'settings-result-' + hits.indexOf(hit);

  // Only the static result label follows a palette jump, never arbitrary
  // search text. Use the same highlight and focus path as the local picker.
  useEffect(() => {
    if (!reveal) return;
    setQuery(reveal.label);
    setFocused(false);
    setIndex(0);
    setTarget(reveal);
  }, [reveal]);

  useEffect(() => {
    if (open) list.current?.querySelector('[aria-selected=true]')?.scrollIntoView?.({ block: 'nearest' });
  }, [index, open]);

  useEffect(() => {
    if (!target) return;
    // The controlled tab may change on a later parent render. Keep the
    // pending destination briefly while the new panel is mounting.
    if (target.tab !== activeTab) {
      const expiry = window.setTimeout(() => setTarget(null), 500);
      return () => clearTimeout(expiry);
    }
    const panel = document.getElementById('settings-panel-' + activeTab);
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
  }, [target, activeTab]);

  function choose(hit: SettingHit) {
    setQuery('');
    setIndex(0);
    setTarget(hit);
    onSelectTab(hit.tab);
  }

  return (
    <div className="settings-search">
      <Search size={14} aria-hidden="true" />
      <input
        id="settings-search-input"
        className="text-input"
        role="combobox"
        aria-label="Search settings"
        aria-expanded={open}
        aria-controls={open ? 'settings-search-options' : undefined}
        aria-activedescendant={open && selected ? optionId(selected) : undefined}
        aria-autocomplete="list"
        autoComplete="off"
        placeholder="Search settings"
        maxLength={160}
        value={query}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onChange={(event) => { setQuery(event.target.value); setIndex(0); setTarget(null); }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            if (query) { setQuery(''); setIndex(0); }
            else event.currentTarget.blur();
          } else if (open && selected && event.key === 'Enter') {
            event.preventDefault();
            choose(selected);
          } else if (open && hits.length && ['ArrowDown', 'ArrowUp'].includes(event.key)) {
            event.preventDefault();
            setIndex((index + (event.key === 'ArrowDown' ? 1 : -1) + hits.length) % hits.length);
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
