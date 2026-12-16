import React from 'react';
import ReactDOM from 'react-dom/client';
import { App } from './App';
import { loadSidebarWidth } from './lib/sidebarLayout';
import './styles/theme.css';
import './styles/workbench.css';

// T71: apply the persisted resizable-sidebar width before the first React
// paint so the shell never flashes the 208px default or shifts after mount.
// The Sidebar keeps this CSS variable in sync while dragging / via keyboard.
document.documentElement.style.setProperty(
  '--sidebar-width',
  `${loadSidebarWidth(undefined, typeof window === 'undefined' ? undefined : window.innerWidth)}px`,
);

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
