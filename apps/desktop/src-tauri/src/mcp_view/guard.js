// Document-start defense in depth. The sandbox, native navigation policy,
// CSP and the app's per-webview ACL stay in force without this script.
(() => {
  'use strict';
  if (window === window.top) return;
  function deny(target, key) {
    if (!target) return;
    try {
      Object.defineProperty(target, key, {
        value: undefined, enumerable: false, writable: false, configurable: false,
      });
    } catch { /* Some engine properties cannot be redefined. */ }
  }
  for (const key of [
    '__TAURI__', '__TAURI_INTERNALS__', '__TAURI_EVENT_PLUGIN_INTERNALS__', 'ipc',
    'RTCPeerConnection', 'webkitRTCPeerConnection', 'RTCIceTransport', 'WebTransport',
    'BroadcastChannel', 'SharedWorker', 'Worker', 'WebSocket', 'EventSource',
    'showOpenFilePicker', 'showSaveFilePicker', 'showDirectoryPicker', 'open', 'print',
  ]) deny(window, key);
  deny(window.chrome, 'webview');
  deny(window.webkit, 'messageHandlers');
  deny(navigator, 'clipboard');
  deny(navigator, 'share');
  // Do not allow a preview to turn an interaction into file access.
  deny(HTMLInputElement.prototype, 'showPicker');
  const block = (event) => event.preventDefault();
  for (const type of ['contextmenu', 'dragover', 'drop', 'submit', 'paste']) {
    window.addEventListener(type, block, true);
  }
  window.addEventListener('click', (event) => {
    if (event.composedPath().some((node) =>
      node instanceof HTMLInputElement && node.type === 'file' ||
      node instanceof HTMLAnchorElement || node instanceof HTMLAreaElement)) block(event);
  }, true);
})();
