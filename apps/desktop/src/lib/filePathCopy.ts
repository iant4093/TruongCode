import { Copy, Files } from 'lucide-react';
import type { ContextMenuSection } from '../components/ContextMenu';
import type { WorkspaceFileContent, WorkspaceFileMatch } from '../contract';
import type { FilePreviewKind } from './filePreview';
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

/** Only a complete snapshot of a text file may be copied as source. The
 * native read cap is 512 KiB. Never derive the text from the rendered DOM. */
export function completeFileText(file: WorkspaceFileContent, kind: FilePreviewKind): string | null {
  if (!['none', 'markdown', 'mermaid', 'html', 'table'].includes(kind) ||
      file.binary !== false || file.truncated !== false || file.office !== undefined ||
      !Number.isSafeInteger(file.size) || file.size <= 0 || file.size > 512 * 1024) return null;
  const text = file.content;
  if (typeof text !== 'string' || text.length === 0 || text.length > file.size ||
      /[\0\p{Cs}]/u.test(text) || new TextEncoder().encode(text).length !== file.size) return null;
  return text;
}

type DocumentCopy = {
  file: WorkspaceFileContent;
  kind: FilePreviewKind;
  preview: boolean;
  dispatch: () => boolean;
  restoreSelection: () => void;
};

// An old rejected write must not fall back to copying over a newer request.
let latest: object | null = null;

export async function copyFilePath(
  value: string, current: () => boolean, focus: HTMLElement, showSuccess = true,
): Promise<boolean> {
  return copyFileValue(value, current, focus, showSuccess ? 'path' : 'quiet-path');
}

async function copyFileValue(
  value: string, current: () => boolean, focus: HTMLElement, kind: 'path' | 'quiet-path' | 'contents',
): Promise<boolean> {
  const valid = () => focus.isConnected && !focus.closest('[hidden], [inert]') && current();
  if (!valid()) return false;
  const request = {};
  latest = request;
  const active = (area?: HTMLTextAreaElement) =>
    latest === request && valid() && document.activeElement === (area ?? focus);
  focus.focus({ preventScroll: true });
  const source = kind === 'contents';
  const copied = await copyToClipboard(value, active, focus, { exact: source });
  if (!active()) return false;
  if (!copied) emitToast('error', source ? 'Could not copy the full file contents.' : 'Could not copy the path.');
  else if (kind !== 'quiet-path') emitToast('success', source ? 'File contents copied.' : 'Path copied.');
  return copied;
}

export function filePathMenu(
  paths: FilePaths | null, current: () => boolean, focus: HTMLElement | null, source?: DocumentCopy,
): ContextMenuSection[] {
  if (!paths || !focus || !current()) return [];
  let used = false;
  const copy = async (text: string) => {
    if (used) return;
    used = true;
    await copyFilePath(text, current, focus);
  };
  const items: ContextMenuSection['items'] = [
    { id: 'copy-relative-path', label: 'Copy relative path', icon: Copy, onSelect: () => copy(paths.relative) },
    { id: 'copy-full-path', label: 'Copy full path', icon: Files, onSelect: () => copy(paths.full) },
  ];
  const text = source && completeFileText(source.file, source.kind);
  if (source && text && source.file.path === paths.relative) {
    const { file } = source;
    const { size, mtime_ms } = file;
    const valid = () => current() && file.content === text && file.size === size && file.mtime_ms === mtime_ms &&
      file.path === paths.relative && matchesFileLabel(file) && !file.binary && !file.truncated && !file.office;
    items.push({
      id: 'copy-file-contents', icon: Copy,
      label: source.preview ? 'Copy source text' : 'Copy file contents',
      onSelect: async () => {
        if (used || !source.dispatch() || !valid()) return;
        used = true;
        await copyFileValue(text, valid, focus, 'contents');
        if (valid() && document.activeElement === focus) source.restoreSelection();
      },
    });
  }
  return [{ id: 'copy-path', items }];
}
