import React from 'react';
import ReactDOM from 'react-dom/client';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { isTauri } from './lib/tauri';
import { loadSidebarWidth } from './lib/sidebarLayout';
import './styles/theme.css';
import './styles/workbench.css';
// Keep terminal styles bundled with the shell so a retried local import
// cannot open an unstyled terminal after an interrupted stylesheet load.
import '@xterm/xterm/css/xterm.css';

const root = ReactDOM.createRoot(document.getElementById('root')!);

async function mount() {
  // The native label alone selects a surface. A URL or another local WebView
  // must never start a second workbench or load its saved drafts and settings.
  const label = isTauri() ? getCurrentWebview().label : 'main';
  if (/^chat-[0-9a-f]{32}$/.test(label)) {
    const { ChatWindow } = await import('./components/ChatWindow');
    root.render(<React.StrictMode><ChatWindow /></React.StrictMode>);
    return;
  }
  if (label === 'settings') {
    const { SettingsWindow } = await import('./components/SettingsWindow');
    root.render(<React.StrictMode><SettingsWindow /></React.StrictMode>);
    return;
  }
  if (label !== 'main') throw new Error('Unknown desktop window');

  // Apply the persisted width before the first React paint.
  document.documentElement.style.setProperty(
    '--sidebar-width', loadSidebarWidth(undefined, window.innerWidth) + 'px',
  );
  const { App } = await import('./App');
  root.render(<React.StrictMode><App /></React.StrictMode>);
}

void mount().catch(() => root.render(
  <div className="content-viewport" role="alert">
    Could not start this window. <button type="button" className="button" onClick={() => window.location.reload()}>Try again</button>
  </div>,
));
