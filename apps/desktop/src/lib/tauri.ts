// Small environment probes and external-link helper shared by the template
// window chrome and the app shell. Everything that talks to the host runtime
// still lives in `contract.ts`; the direct `@tauri-apps/api` usage outside it
// is the template `WindowControls` component (native window actions) and the
// template `openExternalUrl` helper below (scoped `shell:allow-open`).

/** True when the page runs inside a Tauri WebView with the IPC bridge present. */
export const isTauri = (): boolean =>
  typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

/**
 * Open an external URL in the system browser.
 *
 * Inside Tauri this goes through the shell plugin, whose `open` scope in
 * `tauri.conf.json` only permits the TruongCode GitHub Releases URLs. In a
 * plain browser preview it opens a new tab instead.
 */
export async function openExternalUrl(url: string): Promise<void> {
  if (isTauri()) {
    const { open } = await import('@tauri-apps/plugin-shell');
    await open(url);
    return;
  }
  if (typeof window !== 'undefined') {
    window.open(url, '_blank', 'noopener,noreferrer');
  }
}
