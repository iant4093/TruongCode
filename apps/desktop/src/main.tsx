import React from 'react';
import ReactDOM from 'react-dom/client';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { isTauri } from './lib/tauri';
import { paintStartupTheme } from './lib/theme';
import { bindHistoryStorage } from './lib/historyNamespace';
import { observeMousePosition } from './lib/mousePosition';
import './styles/theme.css';
import './styles/workbench.css';
// Keep terminal styles bundled with the shell so a retried local import
// cannot open an unstyled terminal after an interrupted stylesheet load.
import '@xterm/xterm/css/xterm.css';

const root = ReactDOM.createRoot(document.getElementById('root')!);

async function mount() {
  // The native label alone selects a surface. A URL or another local WebView
  // must never start a second workbench or load its saved drafts and settings.
  const native = isTauri();
  const label = native ? getCurrentWebview().label : 'main';
  const chat = /^chat-[0-9a-f]{32}$/.test(label);
  if (!chat && label !== 'settings' && label !== 'main') throw new Error('Unknown desktop window');
  if (!native && (location.protocol === 'tauri:' || location.hostname === 'tauri.localhost')) {
    throw new Error('Missing desktop bridge');
  }
  // contract.ts transitively imports state modules. This one startup call
  // must finish first, even when opening a detached view.
  await bindHistoryStorage(() => native ? invoke('history_namespace') : Promise.resolve(null));
  document.documentElement.removeAttribute('data-awaiting-history');
  if (chat || label === 'main') observeMousePosition();
  if (chat) {
    const { ChatWindow } = await import('./components/ChatWindow');
    root.render(<React.StrictMode><ChatWindow /></React.StrictMode>);
    return;
  }
  if (label === 'settings') {
    const { SettingsWindow } = await import('./components/SettingsWindow');
    root.render(<React.StrictMode><SettingsWindow /></React.StrictMode>);
    return;
  }
  // The workbench may take several frames to load. A detached window must
  // never read the workbench's saved preferences to choose its canvas.
  const stopStartupTheme = paintStartupTheme(document.documentElement);
  const [{ loadSidebarWidth }, { App }] = await Promise.all([
    import('./lib/sidebarLayout'), import('./App'),
  ]).finally(stopStartupTheme);
  document.documentElement.style.setProperty(
    '--sidebar-width', loadSidebarWidth(undefined, window.innerWidth) + 'px',
  );
  root.render(<React.StrictMode><App /></React.StrictMode>);
}

void mount().catch(() => {
  document.documentElement.removeAttribute('data-awaiting-history');
  root.render(
    <div className="content-viewport" role="alert">
      Could not start this window. <button type="button" className="button" onClick={() => window.location.reload()}>Try again</button>
    </div>,
  );
});
