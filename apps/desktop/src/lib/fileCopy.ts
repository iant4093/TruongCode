import { Download } from 'lucide-react';
import type { ContextMenuItem } from '../components/ContextMenu';
import { saveWorkspaceCopy, validNativeTicket, type WorkspaceFileContent } from '../contract';
import { emitToast } from './toastBus';

// Keep the native picker exclusive across menu rebuilds and tab switches.
// The host holds a separate permit until the OS dialog actually exits.
let saving = false;

export function saveCopyAction(
  file: WorkspaceFileContent,
  anchor: HTMLButtonElement,
  dispatch: () => boolean,
  current: () => boolean,
): ContextMenuItem | null {
  const { copy_ticket: ticket, path, size, mtime_ms } = file;
  if (!validNativeTicket(ticket) || !Number.isSafeInteger(size) || size < 0) return null;
  const valid = () => current() && file.copy_ticket === ticket && file.path === path &&
    file.size === size && file.mtime_ms === mtime_ms;
  let used = false;
  return {
    id: 'save-file-copy', label: 'Save a copy…', icon: Download, enabled: !saving,
    onSelect: async () => {
      if (used || saving || !dispatch() || !valid()) return;
      used = true;
      saving = true;
      try {
        anchor.focus({ preventScroll: true });
        if (!valid()) return;
        const saved = await saveWorkspaceCopy(ticket);
        if (saved && valid()) emitToast('success', 'File copy saved.');
      } catch (error) {
        if (!valid()) return;
        const message = error === 'Choose a new local file with the suggested extension.'
          ? 'Choose a new file with the suggested extension. Existing files are never replaced.'
          : 'Could not save a copy. Refresh the file and try again.';
        emitToast('error', message);
      } finally {
        saving = false;
      }
    },
  };
}
