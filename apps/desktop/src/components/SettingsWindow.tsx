import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ArrowUpRight, LayoutPanelLeft, MessagesSquare, Palette } from 'lucide-react';
import { settingsWindowAction, settingsWindowControl, subscribeSettingsWindow } from '../contract';
import { applyPreferencesToDocument } from '../lib/preferences';
import { nextInterfaceZoom, useWheelZoom } from '../lib/wheelZoom';
import { SETTINGS_TABS, type SettingsTabId } from '../lib/settings';
import {
  matchesDisplay, validDisplayPatch, validDisplayUpdate,
  type DisplayPrefs, type SettingsWindowTab,
} from '../lib/settingsWindow';
import { AppearancePanel, LayoutOptions, TimelinePanel } from './SettingsPages';
import { CaptionButtons, isWindowsPlatform } from './WindowControls';
import { SettingsSearch } from './SettingsSearch';

const tabs = [
  { id: 'appearance', label: 'Appearance', icon: Palette },
  { id: 'timeline', label: 'Timeline', icon: MessagesSquare },
  { id: 'layout', label: 'Layout', icon: LayoutPanelLeft },
] as const;
const more = SETTINGS_TABS.filter(({ id }) => id !== 'appearance' && id !== 'timeline');
const disconnected = 'Could not reach the workbench. Retry or reopen this window from Settings.';

type Change = {
  patch: Partial<DisplayPrefs>;
  queued?: Partial<DisplayPrefs>;
  timeout: number;
};

// This WebView has no window plugin permission. All controls are bound by
// the native host to the caller's own window.
function TitleBar({ onError }: { onError: (error: string) => void }) {
  const windows = isWindowsPlatform();
  const [maximized, setMaximized] = useState(false);
  const latest = useRef(0);
  async function control(command: Parameters<typeof settingsWindowControl>[0]) {
    const reading = command === 'isMaximized' || command === 'toggleMaximize';
    const key = reading ? ++latest.current : null;
    try {
      const next = await settingsWindowControl(command);
      if (key === latest.current) {
        document.documentElement.classList.toggle('is-maximized', next);
        setMaximized(next);
      }
    } catch {
      onError('Could not control this window. Try again or use the system window menu.');
    }
  }

  useEffect(() => {
    const resize = () => void control('isMaximized');
    const close = (event: KeyboardEvent) => {
      if (event.isComposing || event.repeat || event.defaultPrevented || event.altKey || event.shiftKey ||
          event.metaKey === event.ctrlKey || event.key.toLowerCase() !== 'w') return;
      event.preventDefault();
      void control('close');
    };
    window.addEventListener('keydown', close);
    if (windows) {
      window.addEventListener('resize', resize);
      resize();
    }
    return () => {
      latest.current++;
      window.removeEventListener('resize', resize);
      window.removeEventListener('keydown', close);
    };
  }, [windows]);

  return (
    <header className={'display-titlebar' + (windows ? ' windows-captions-layer' : '')}>
      <h1 onPointerDown={(event) => {
        if (event.isPrimary && event.button === 0 && event.currentTarget === event.target) {
          event.preventDefault();
          void control('drag');
        }
      }}>Display settings</h1>
      {windows && <CaptionButtons maximized={maximized} onClose={() => void control('close')}
        onToggle={() => void control('toggleMaximize')} onMinimize={() => void control('minimize')} />}
    </header>
  );
}

export function SettingsWindow() {
  const [attempt, retry] = useState(0);
  const [prefs, setPrefs] = useState<DisplayPrefs | null>(null);
  const [tab, setTab] = useState<SettingsWindowTab>('appearance');
  const [destination, setDestination] = useState<SettingsTabId>('preferences');
  const [error, setError] = useState('');
  const [saving, setSaving] = useState(false);
  const [stoppingGestures, setStoppingGestures] = useState(false);
  const pending = useRef<Change | null>(null);
  const buttons = useRef<(HTMLButtonElement | null)[]>([]);

  useWheelZoom(direction => {
    if (!prefs || error) return;
    const request = pending.current;
    const current = request?.queued?.zoom ?? request?.patch.zoom ?? prefs.zoom;
    const zoom = nextInterfaceZoom(current, direction);
    if (zoom !== current) change({ zoom });
  }, { enabled: !!prefs && !error, keyboard: true, gestures: !!prefs?.pinchZoom && !stoppingGestures });

  function openInWorkbench() {
    void settingsWindowAction({ type: 'open', tab: destination }).catch(() => setError(disconnected));
  }

  function finishSaving() {
    setSaving(false);
    setStoppingGestures(false);
  }

  function change(patch: Partial<DisplayPrefs>) {
    if (!validDisplayPatch(patch)) {
      setError('This display option is unavailable. Retry to reload the saved settings.');
      return;
    }
    // Don't queue a zoom behind a click that just disabled gestures.
    if (patch.pinchZoom === false) setStoppingGestures(true);
    // Serialize edits and send only touched fields. Changes to other display
    // options in the workbench can arrive between two clicks here.
    if (pending.current) {
      pending.current.queued = { ...pending.current.queued, ...patch };
      return;
    }
    const failed = () => {
      if (pending.current !== changeRequest) return;
      window.clearTimeout(changeRequest.timeout);
      pending.current = null;
      finishSaving();
      setError(disconnected);
    };
    const changeRequest: Change = { patch, timeout: window.setTimeout(failed, 5000) };
    pending.current = changeRequest;
    setSaving(true);
    setError('');
    void settingsWindowAction({ type: 'change', patch }).catch(failed);
  }

  useEffect(() => {
    let current = true;
    const failed = () => {
      if (!current) return;
      current = false;
      window.clearTimeout(timer);
      if (pending.current) window.clearTimeout(pending.current.timeout);
      pending.current = null;
      finishSaving();
      setPrefs(null);
      setError(disconnected);
    };
    const timer = window.setTimeout(failed, 5000);
    // Defer until after StrictMode's probe so only the live mount subscribes.
    queueMicrotask(async () => {
      if (!current) return;
      try {
        await subscribeSettingsWindow((update) => {
          if (!current) return;
          if (!validDisplayUpdate(update)) return failed();
          window.clearTimeout(timer);
          setPrefs(update.preferences);
          if (update.tab !== null) setTab(update.tab);
          const request = pending.current;
          if (!request) return;
          window.clearTimeout(request.timeout);
          pending.current = null;
          finishSaving();
          if (!matchesDisplay(update.preferences, request.patch)) {
            setError('The workbench did not save that change. Check the current value and retry.');
          } else if (request.queued) change(request.queued);
        });
      } catch {
        failed();
      }
    });
    return () => {
      current = false;
      window.clearTimeout(timer);
      if (pending.current) window.clearTimeout(pending.current.timeout);
      pending.current = null;
    };
  }, [attempt]);

  useLayoutEffect(() => {
    if (!prefs) return;
    const paint = () => applyPreferencesToDocument(prefs);
    paint();
    const scheme = window.matchMedia?.('(prefers-color-scheme: light)');
    scheme?.addEventListener('change', paint);
    return () => scheme?.removeEventListener('change', paint);
  }, [prefs]);

  return (
    <div className="display-settings-window">
      <TitleBar onError={setError} />
      <div className="content-viewport">
        {error && (
          <div role="alert" className="display-settings-error">
            <span>{error}</span>
            <button type="button" className="button" onClick={() => {
              setPrefs(null);
              finishSaving();
              setError('');
              retry((count) => count + 1);
            }}>Retry connection</button>
          </div>
        )}
        <div className="settings-view settings-layout">
          <aside className="settings-nav" aria-label="Display settings navigation">
            {prefs && !error && (
              <SettingsSearch
                displayLayout={prefs.interfaceLayout}
                activeTab={tab === 'layout' ? 'preferences' : tab}
                onSelectTab={next => {
                  if (next === 'preferences') setTab('layout');
                  else if (next === 'appearance' || next === 'timeline') setTab(next);
                }}
              />
            )}
            <div role="tablist" className="settings-tabs" aria-label="Display sections" aria-orientation="vertical">
              {tabs.map(({ id, icon: Icon, label }, index) => (
                <button type="button" role="tab" key={id} id={'display-tab-' + id}
                  ref={(node) => { buttons.current[index] = node; }}
                  aria-selected={tab === id} tabIndex={tab === id ? 0 : -1}
                  aria-controls="display-panel" className={'settings-tab' + (tab === id ? ' is-active' : '')}
                  onClick={() => setTab(id)} onKeyDown={(event) => {
                    if (event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
                    const next = event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1
                      : ['ArrowUp', 'ArrowLeft'].includes(event.key) ? (index + tabs.length - 1) % tabs.length
                      : ['ArrowDown', 'ArrowRight'].includes(event.key) ? (index + 1) % tabs.length : -1;
                    if (next < 0) return;
                    event.preventDefault();
                    setTab(tabs[next].id);
                    buttons.current[next]?.focus();
                  }}>
                  <Icon size={15} aria-hidden="true" /> {label}
                </button>
              ))}
            </div>
            <label className="display-settings-more">More settings
              <select className="settings-select" value={destination}
                onChange={(event) => setDestination(event.target.value as SettingsTabId)}>
                {more.map((page) => <option key={page.id} value={page.id}>{page.label}</option>)}
              </select>
            </label>
            <button type="button" className="settings-back-link" onClick={openInWorkbench}>
              Open in workbench <ArrowUpRight size={14} aria-hidden="true" />
            </button>
          </aside>
          <main role="tabpanel" className="settings-main settings-tab-panel" aria-busy={saving}
            id="display-panel" aria-labelledby={'display-tab-' + tab} tabIndex={0}>
            {!prefs && !error && <p role="status">Loading settings…</p>}
            {prefs && tab === 'appearance' && (
              <AppearancePanel preferences={prefs} onChangePreferences={change} previewDisabled={saving || !!error} />
            )}
            {prefs && tab === 'timeline' && <TimelinePanel preferences={prefs} onChangePreferences={change} />}
            {prefs && tab === 'layout' && (
              <>
                <div className="settings-page-head">
                  <div>
                    <h3 className="settings-page-title">Layout</h3>
                    <p className="muted settings-page-sub">Choose where chats appear and which panels reopen with them.</p>
                  </div>
                </div>
                <LayoutOptions preferences={prefs} onChangePreferences={change} />
              </>
            )}
          </main>
        </div>
      </div>
    </div>
  );
}
