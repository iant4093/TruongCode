import { useCallback, useId, useLayoutEffect, useRef, useState } from 'react';
import { Check } from 'lucide-react';
import type { EffectiveKeymap } from '../lib/keymap';
import { pickerAliases, pickerStep } from '../lib/pickerNavigation';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { APPEARANCE_CHANGE_EVENT, startThemePreview } from '../lib/themePreview';
import { currentResolvedScheme, isThemePresetId, THEME_PRESETS, type ThemePreset, type ThemePresetId } from '../lib/themes';

interface PickerProps {
  pickerKeymap?: EffectiveKeymap;
  saved: ThemePresetId;
  onApply: (id: ThemePresetId) => void;
}

function PresetCard({ preset, selected }: { preset: ThemePreset; selected: boolean }) {
  return (
    <>
      <span className="theme-preset-swatch" aria-hidden="true">
        {preset.swatches.map((color, index) => (
          <span key={index} style={{ background: color }} />
        ))}
      </span>
      <span className="theme-preset-copy">
        <span className="theme-preset-name">
          {preset.label}
          {selected && <Check size={12} aria-hidden="true" />}
        </span>
        <span className="theme-preset-desc">{preset.description}</span>
      </span>
    </>
  );
}

export function ThemePresets({ saved, owner, disabled, onApply, pickerKeymap }: PickerProps & {
  owner: string;
  disabled: boolean;
}) {
  const note = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const restoreFocus = useRef(false);
  const [scheme, setScheme] = useState(() => currentResolvedScheme());
  const [preview, setPreview] = useState<string | null>(null);
  const available = scheme === 'dark' && !disabled && isThemePresetId(saved);
  const open = available && preview === owner;
  const close = useCallback((focus: boolean) => {
    restoreFocus.current = focus;
    setPreview(null);
  }, []);

  useLayoutEffect(() => {
    const refresh = () => setScheme(currentResolvedScheme());
    refresh();
    window.addEventListener(APPEARANCE_CHANGE_EVENT, refresh);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, refresh);
  }, []);

  useLayoutEffect(() => {
    if (open) return;
    if (preview !== null) setPreview(null);
    if (restoreFocus.current && document.activeElement === document.body &&
        !document.querySelector('[aria-modal="true"]')) trigger.current?.focus();
    restoreFocus.current = false;
  }, [open, preview]);

  return (
    <div className="settings-pref-block theme-preset-picker">
      <div className="theme-preset-header">
        <div className="settings-pref-copy">
          <div className="settings-pref-title">Theme preset</div>
          <div id={note} className="settings-pref-desc">
            {open ? 'Use the arrow keys or hover to preview. Enter applies. Esc cancels.'
              : 'Dark presets apply in Dark mode. Light uses Daylight.'}
          </div>
        </div>
        {!open && scheme === 'dark' && (
          <button type="button" ref={trigger} tabIndex={0} className="button"
            aria-label="Preview themes" aria-disabled={!available} onClick={() => {
              if (available) setPreview(owner);
            }}>Preview</button>
        )}
      </div>
      {open ? (
        <ThemePreview key={owner} pickerKeymap={pickerKeymap} saved={saved}
          onApply={onApply} onClose={close} note={note} />
      ) : (
        <div className="theme-preset-grid" role="radiogroup" aria-label="Theme preset">
          {THEME_PRESETS.map(preset => (
            <label key={preset.id} data-theme-option={preset.id}
              className={'theme-preset-card' + (saved === preset.id ? ' is-selected' : '')}>
              <input type="radio" className="theme-preset-radio" name="theme-preset"
                value={preset.id} checked={saved === preset.id} onChange={() => onApply(preset.id)} />
              <PresetCard preset={preset} selected={saved === preset.id} />
            </label>
          ))}
        </div>
      )}
    </div>
  );
}

function ThemePreview({ saved, onApply, onClose, note, pickerKeymap }: PickerProps & {
  onClose: (focus: boolean) => void;
  note: string;
}) {
  const id = useId();
  const panel = useRef<HTMLDivElement>(null);
  const grid = useRef<HTMLDivElement>(null);
  const preview = useRef<ReturnType<typeof startThemePreview>>(null);
  const applying = useRef(false);
  const pending = useRef<{ index: number; timer: number } | null>(null);
  const warmed = useRef(false);
  const [index, setIndex] = useState(() => THEME_PRESETS.findIndex(theme => theme.id === saved));
  const selected = THEME_PRESETS[index];

  const clearHover = useCallback(() => {
    if (pending.current) window.clearTimeout(pending.current.timer);
    pending.current = null;
  }, []);

  const close = useCallback((focus = false) => {
    clearHover();
    preview.current?.close();
    preview.current = null;
    onClose(focus);
  }, [clearHover, onClose]);

  useLayoutEffect(() => {
    const cancel = () => close();
    const outside = (event: Event) => {
      if (event.target instanceof Node && !panel.current?.contains(event.target)) cancel();
    };
    const changed = (event: StorageEvent) => {
      if (event.key === null || event.key === PREFS_STORAGE_KEY) cancel();
    };
    const active = startThemePreview(document.documentElement, saved, () => {
      if (!applying.current) cancel();
    });
    if (!active) return cancel();
    preview.current = active;
    grid.current?.focus({ preventScroll: true });
    panel.current?.scrollIntoView?.({ block: 'nearest' });
    grid.current?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
    window.addEventListener('blur', cancel);
    window.addEventListener('storage', changed);
    document.addEventListener('visibilitychange', cancel);
    document.addEventListener('focusin', outside, true);
    document.addEventListener('pointerdown', outside, true);
    return () => {
      window.removeEventListener('blur', cancel);
      window.removeEventListener('storage', changed);
      document.removeEventListener('visibilitychange', cancel);
      document.removeEventListener('focusin', outside, true);
      document.removeEventListener('pointerdown', outside, true);
      clearHover();
      preview.current = null;
      active.close();
    };
  }, [clearHover, close, saved]);

  function choose(next: number, keyboard: boolean) {
    clearHover();
    if (!preview.current?.show(THEME_PRESETS[next].id)) return close();
    setIndex(next);
    warmed.current = true;
    if (keyboard) document.getElementById(id + next)?.scrollIntoView?.({ block: 'nearest' });
  }

  function hover(next: number) {
    if (pending.current?.index === next) return;
    clearHover();
    if (index === next) return;
    const timer = window.setTimeout(() => choose(next, false), warmed.current ? 35 : 180);
    pending.current = { index: next, timer };
  }

  function apply() {
    if (!preview.current?.valid() || document.querySelector('[aria-modal="true"]')) return close();
    applying.current = true;
    try {
      if (selected.id !== saved) onApply(selected.id);
    } finally {
      close(true);
      applying.current = false;
    }
  }

  return (
    <div className="theme-preview" ref={panel} onKeyDown={event => {
      if (event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
          event.metaKey || event.altKey || event.getModifierState('AltGraph')) return;
      // Ctrl+N/P are macOS popover aliases, including their Shift variants.
      // Other platforms own these keys for New chat and Quick Open.
      const alias = pickerStep(event.nativeEvent, { keymap: pickerKeymap, anchor: grid.current, allowShift: true });
      if (!alias && (event.ctrlKey || event.shiftKey)) return;
      const key = alias === 'next' ? 'ArrowDown' : alias === 'previous' ? 'ArrowUp' : event.key;
      if (key !== 'Escape' && event.target !== grid.current) return;
      const count = THEME_PRESETS.length;
      const next = key === 'Home' ? 0 : key === 'End' ? count - 1
        : ['ArrowLeft', 'ArrowUp'].includes(key) ? (index + count - 1) % count
        : ['ArrowRight', 'ArrowDown'].includes(key) ? (index + 1) % count : -1;
      if (next < 0 && !['Escape', 'Enter', ' '].includes(key)) return;
      event.preventDefault();
      event.stopPropagation();
      if (next >= 0) choose(next, true);
      else if (!event.repeat && event.key === 'Enter') apply();
      else if (!event.repeat && event.key === 'Escape') close(true);
    }}>
      <div className="theme-preset-grid" ref={grid} role="listbox" tabIndex={0}
        aria-keyshortcuts={pickerAliases(pickerKeymap, true)}
        aria-label="Theme preview" aria-describedby={note} aria-activedescendant={id + index}>
        {THEME_PRESETS.map((preset, next) => (
          <div role="option" key={preset.id} id={id + next} aria-selected={next === index}
            className={'theme-preset-card' + (next === index ? ' is-selected' : '')}
            onPointerMove={event => {
              if (event.pointerType === 'mouse' && !event.buttons) hover(next);
            }}
            onPointerLeave={clearHover}
            onClick={() => {
              choose(next, false);
              grid.current?.focus({ preventScroll: true });
            }}>
            <PresetCard preset={preset} selected={next === index} />
          </div>
        ))}
      </div>
      {/* Default WebKit keyboard navigation skips buttons without an explicit tab stop. */}
      <div className="theme-preview-actions">
        <button type="button" tabIndex={0} className="button button-primary" onClick={apply}>Apply {selected.label}</button>
        <button type="button" tabIndex={0} className="button button-quiet" onClick={() => close(true)}>Cancel</button>
      </div>
    </div>
  );
}
