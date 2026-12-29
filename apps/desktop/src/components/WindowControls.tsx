// Template window chrome: native macOS traffic lights (overlay titlebar) and
// custom Windows 11 caption buttons for the frameless window. Close calls
// `w.close()` — the native host honors the Windows tray preference.
import { useEffect, useState } from 'react';
import type { FC } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { isTauri } from '../lib/tauri';

export { isWindowsPlatform } from '../lib/tray';

type AppWindow = ReturnType<typeof getCurrentWindow>;
const run = (fn: (w: AppWindow) => Promise<unknown>) => () => {
  if (!isTauri()) return;
  try {
    void fn(getCurrentWindow()).catch(() => {});
  } catch {
    // ignore outside Tauri
  }
};

const Glyph: FC<{ kind: 'minimize' | 'maximize' | 'restore' | 'close' }> = ({ kind }) => (
  <svg
    width="10"
    height="10"
    viewBox="0 0 10 10"
    aria-hidden="true"
    fill="none"
    stroke="currentColor"
    strokeWidth="1"
    shapeRendering="crispEdges"
  >
    {kind === 'minimize' && <path d="M0 5.5h10" />}
    {kind === 'maximize' && <rect x="0.5" y="0.5" width="9" height="9" rx="1" />}
    {kind === 'restore' && (
      <>
        <rect x="0.5" y="2.5" width="7" height="7" rx="1" />
        <path d="M2.5 2.5V1.5a1 1 0 0 1 1-1h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-1" />
      </>
    )}
    {kind === 'close' && <path d="M0.5 0.5l9 9M9.5 0.5l-9 9" shapeRendering="geometricPrecision" />}
  </svg>
);

let sharedMaximized = false;
const listeners = new Set<(m: boolean) => void>();
let initialized = false;
let stateRequest = 0;

async function syncWindowState(): Promise<void> {
  const request = ++stateRequest;
  try {
    const win = getCurrentWindow();
    const [maximized, fullscreen] = await Promise.all([win.isMaximized(), win.isFullscreen()]);
    // An earlier resize may resolve after the newest maximize/restore click.
    if (request !== stateRequest) return;
    sharedMaximized = maximized;
    document.documentElement.classList.toggle('is-maximized', maximized);
    document.documentElement.classList.toggle('is-fullscreen', fullscreen);
    listeners.forEach((fn) => fn(maximized));
  } catch {
    // Keep the last known state when the window is closing.
  }
}

/**
 * Keeps `html.is-maximized` and `html.is-fullscreen` in sync with native Tauri
 * window state so frameless window corner radii and macOS fullscreen padding
 * adjust cleanly.
 */
export function ensureWindowStateWatcher(): void {
  if (initialized || !isTauri()) return;
  initialized = true;
  void syncWindowState();
  try {
    void getCurrentWindow().onResized(syncWindowState).catch(() => {
      initialized = false;
    });
  } catch {
    initialized = false;
  }
}

let captionPending = false;

/** A resize notification may race the native reply. Use the live window
 * for the decision and recheck the originating view after the async read. */
export async function runCaptionKey(
  key: 'windowFullscreen' | 'windowClose', current: () => boolean,
): Promise<void> {
  if (captionPending || !isTauri() || !current()) return;
  captionPending = true;
  try {
    const win = getCurrentWindow();
    if (win.label !== 'main') return;
    if (key === 'windowClose') {
      // Same native close request as the caption, including close to tray.
      await win.close();
      return;
    }
    const fullscreen = await win.isFullscreen();
    if (typeof fullscreen !== 'boolean' || !current()) return;
    await win.setFullscreen(!fullscreen);
    await syncWindowState();
  } finally {
    captionPending = false;
  }
}

/** Custom Windows 11 caption buttons for the frameless Tauri window. */
export const WindowsCaptionButtons: FC = () => {
  const [maximized, setMaximized] = useState(sharedMaximized);
  useEffect(() => {
    if (!isTauri()) return;
    ensureWindowStateWatcher();
    setMaximized(sharedMaximized);
    listeners.add(setMaximized);
    return () => {
      listeners.delete(setMaximized);
    };
  }, []);
  return <CaptionButtons maximized={maximized}
    onMinimize={run((w) => w.minimize())}
    onToggle={run(async (w) => {
      await w.toggleMaximize();
      await syncWindowState();
    })}
    onClose={run((w) => w.close())} />;
};

/** Shared caption glyphs. Each native window supplies only its own controls. */
export const CaptionButtons: FC<{
  maximized: boolean;
  onMinimize: () => void;
  onToggle: () => void;
  onClose: () => void;
}> = ({ maximized, onMinimize, onToggle, onClose }) => {
  return (
    <div className="caption-buttons">
      <button
        type="button"
        className="caption-button"
        aria-label="Minimize window"
        title="Minimize"
        onClick={onMinimize}
      >
        <Glyph kind="minimize" />
      </button>
      <button
        type="button"
        className="caption-button"
        aria-label={maximized ? 'Restore window' : 'Maximize window'}
        title={maximized ? 'Restore Down' : 'Maximize'}
        onClick={onToggle}
      >
        <Glyph kind={maximized ? 'restore' : 'maximize'} />
      </button>
      <button
        type="button"
        className="caption-button caption-close"
        aria-label="Close window"
        title="Close"
        onClick={onClose}
      >
        <Glyph kind="close" />
      </button>
    </div>
  );
};
