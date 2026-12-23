import { Copy, Files } from 'lucide-react';
import type { ContextMenuSection } from '../components/ContextMenu';
import type { WorkspaceFileMatch } from '../contract';
import { copyToClipboard } from './clipboard';
import { diagnosticFile } from './lspDiagnostic';
import { emitToast } from './toastBus';

type FilePaths = { relative: string; full: string };

export function matchesFileLabel(row: WorkspaceFileMatch): boolean {
  if (typeof row?.path !== 'string') return false;
  const i = row.path.lastIndexOf('/');
  return row.name === row.path.slice(i + 1) && row.dir === (i < 0 ? '' : row.path.slice(0, i));
}

/** The native listing is slash-relative, even on Windows. Require the
 * displayed spelling to round-trip unchanged through the workspace rules.
 * This is only a clipboard string, never a target for file access. */
export function filePaths(workspace: string | undefined, relative: string): FilePaths | null {
  if (typeof workspace !== 'string' || typeof relative !== 'string' ||
      diagnosticFile(workspace, relative) !== relative) return null;
  const root = workspace.replace(/\\/g, '/')
    .replace(/^\/\/\?\/UNC\//, '//').replace(/^\/\/\?\/(?=[a-z]:\/)/i, '');
  const windows = root.startsWith('//') || /^[a-z]:\//i.test(root);
  if (root.slice(windows && root.startsWith('//') ? 2 : 0).includes('//')) return null;
  const joined = (root.endsWith('/') ? root : root + '/') + relative;
  const full = windows ? joined.replace(/\//g, '\\') : joined;
  return diagnosticFile(workspace, full) === relative ? { relative, full } : null;
}

// An old rejected write must not fall back to copying over a newer request.
let latest: object | null = null;

export async function copyFilePath(
  value: string, current: () => boolean, focus: HTMLElement, showSuccess = true,
): Promise<boolean> {
  const valid = () => focus.isConnected && !focus.closest('[hidden], [inert]') && current();
  if (!valid()) return false;
  const request = {};
  latest = request;
  const active = () => latest === request && valid();
  focus.focus({ preventScroll: true });
  const copied = await copyToClipboard(value, active);
  if (!active()) return false;
  if (document.activeElement === document.body) focus.focus({ preventScroll: true });
  if (!active()) return false;
  if (!copied) emitToast('error', 'Could not copy the path.');
  else if (showSuccess) emitToast('success', 'Path copied.');
  return copied;
}

export function filePathMenu(
  paths: FilePaths | null, current: () => boolean, focus: HTMLElement | null,
): ContextMenuSection[] {
  if (!paths || !focus || !current()) return [];
  let used = false;
  const copy = async (text: string) => {
    if (used) return;
    used = true;
    await copyFilePath(text, current, focus);
  };
  return [{ id: 'copy-path', items: [
    { id: 'copy-relative-path', label: 'Copy relative path', icon: Copy, onSelect: () => copy(paths.relative) },
    { id: 'copy-full-path', label: 'Copy full path', icon: Files, onSelect: () => copy(paths.full) },
  ] }];
}
