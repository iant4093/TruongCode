// T32 open-in helpers: pure editor selection, menu models, labels and status
// copy shared by the file viewer, Quick Open and the project context menus.
// No React/DOM/Tauri here so every decision is unit-testable.

import type { OpenInEditor } from '../contract';
import type { MenuItemSpec, MenuSectionSpec } from './contextMenu';

/** The system default handler id; always available and always the fallback. */
export const SYSTEM_EDITOR_ID = 'system';

/** Editor ids this build can open a workspace file/folder in (matches `open_in.rs`). */
export const OPEN_IN_EDITOR_IDS = ['system', 'vscode', 'cursor', 'zed', 'sublime'] as const;
export type ExternalEditorId = Exclude<typeof OPEN_IN_EDITOR_IDS[number], 'system'>;
export const EDITOR_NAMES: Record<ExternalEditorId, string> = {
  vscode: 'VS Code', cursor: 'Cursor', zed: 'Zed', sublime: 'Sublime Text',
};

export function isExternalEditor(id: unknown): id is ExternalEditorId {
  return typeof id === 'string' && Object.hasOwn(EDITOR_NAMES, id);
}

// The preference belongs to a particular visible inventory. Menus and their
// callbacks must keep using that same snapshot, even across a Settings edit.
export type EditorOption = OpenInEditor & { readonly preferred?: true };

/**
 * Shown until `open_in_editors` resolves (or when the host call fails): the
 * system default is always available, so the Open in editor button still works
 * through the backend's own default selection.
 */
export const FALLBACK_OPEN_IN_EDITORS: readonly OpenInEditor[] = [
  { id: SYSTEM_EDITOR_ID, label: 'System default', available: true },
];

const TERMINAL_IDS = new Set([
  'terminal', 'iterm2', 'ghostty', 'warp', 'windows-terminal', 'powershell', 'pwsh',
  'gnome-terminal', 'konsole', 'xfce4-terminal', 'alacritty',
]);

export function isExternalTerminal(id: string | null): id is string {
  return id !== null && TERMINAL_IDS.has(id);
}

function terminals(editors: readonly OpenInEditor[]): OpenInEditor[] {
  return editors.filter(({ id, available }) => available && isExternalTerminal(id));
}

/** Keep all terminal handlers and ids separate from editor defaults. */
export function terminalMenuSections(editors: readonly OpenInEditor[]): MenuSectionSpec[] {
  const items = terminals(editors).map(({ id, label }) => ({
    id: `terminal:${id}`,
    label,
    enabled: true,
    description: `Open the folder in ${label}`,
  }));
  return items.length > 0 ? [{ id: 'terminals', label: 'Open folder in', items }] : [];
}

export function terminalMenuHandlers(editors: readonly OpenInEditor[], open: (id: string) => void) {
  return Object.fromEntries(terminals(editors).map(({ id }) => [
    `terminal:${id}`,
    { restoreFocusOnSelect: true, onSelect: () => open(id) },
  ]));
}

/** Only installed editors can serve as the default. */
export function offeredEditors(editors: readonly OpenInEditor[]): OpenInEditor[] {
  const available = editors.filter((editor) =>
    editor.available && (OPEN_IN_EDITOR_IDS as readonly string[]).includes(editor.id));
  return available.length > 0 ? available : [...FALLBACK_OPEN_IN_EDITORS];
}

/**
 * Use the chosen installed IDE. Automatic picks the first installed IDE in
 * allowlist order, falling back to the system default if detection failed.
 */
export function defaultOpenInEditor(editors: readonly EditorOption[]): string {
  return preferredEditor(editors)?.id ?? automaticEditor(editors);
}

function preferredEditor(editors: readonly EditorOption[]) {
  return editors.find((entry) => entry.preferred && entry.available && isExternalEditor(entry.id));
}

/** Only the displayed default can open a file together with its project.
 * Do not quietly substitute another IDE if that editor lacks this action. */
export function projectEditor(editors: readonly OpenInEditor[]) {
  const id = defaultOpenInEditor(editors);
  return (id === 'vscode' || id === 'cursor' || id === 'zed') &&
    editors.filter((editor) => editor.id === id).length === 1 ? id : null;
}

export function automaticEditor(editors: readonly OpenInEditor[]): string {
  for (const id of OPEN_IN_EDITOR_IDS) {
    if (id === SYSTEM_EDITOR_ID) continue;
    if (editors.some((editor) => editor.id === id && editor.available)) return id;
  }
  return SYSTEM_EDITOR_ID;
}

/** Human label for an editor id (`VS Code`, `System default`, …). */
export function editorLabel(editors: readonly OpenInEditor[], id: string): string {
  const found = editors.find((editor) => editor.id === id);
  if (found) return found.label;
  if (id === SYSTEM_EDITOR_ID) return 'System default';
  return id;
}

/** Visible text for the viewer's primary button: "Open in VS Code" / "Open in editor". */
export function openInButtonLabel(editors: readonly OpenInEditor[]): string {
  const id = defaultOpenInEditor(editors);
  return id === SYSTEM_EDITOR_ID ? 'Open in editor' : `Open in ${editorLabel(editors, id)}`;
}

/** Accessible name/tooltip for the primary button, always naming the action. */
export function openInButtonTitle(editors: readonly OpenInEditor[]): string {
  const id = defaultOpenInEditor(editors);
  return id === SYSTEM_EDITOR_ID
    ? 'Open in the system default editor'
    : `Open in editor — ${editorLabel(editors, id)}`;
}

/** Text for the "Open in editor" row in the Quick Open context menu. */
export function quickOpenEditorLabel(editors: readonly OpenInEditor[]): string {
  return openInButtonLabel(editors);
}

export function editorMenuId(id: string): string {
  return `editor:${id}`;
}

/** Map a menu item id back to an editor id, or null for non-editor items. */
export function editorIdFromMenuId(itemId: string): string | null {
  if (!itemId.startsWith('editor:')) return null;
  const id = itemId.slice('editor:'.length);
  return (OPEN_IN_EDITOR_IDS as readonly string[]).includes(id) ? id : null;
}

export type PlatformKind = 'mac' | 'windows' | 'other';

/** Platform bucket from a user agent (macOS / Windows / everything else). */
export function platformKind(userAgent?: string | null): PlatformKind {
  const ua =
    userAgent ?? (typeof navigator !== 'undefined' ? navigator.userAgent || '' : '');
  if (/Mac/i.test(ua)) return 'mac';
  if (/Win/i.test(ua)) return 'windows';
  return 'other';
}

/** Platform-specific wording for the reveal action. */
export function revealLabel(kind: PlatformKind): string {
  if (kind === 'mac') return 'Reveal in Finder';
  if (kind === 'windows') return 'Show in File Explorer';
  return 'Reveal in file manager';
}

/** Short error toast when the file manager could not be opened. */
export function revealFailureToast(kind: PlatformKind): string {
  if (kind === 'mac') return 'Could not reveal in Finder.';
  if (kind === 'windows') return 'Could not show in File Explorer.';
  return 'Could not reveal in the file manager.';
}

/** Short error toast when the editor could not be opened. */
export function openInFailureToast(editorId: string): string {
  if (editorId === SYSTEM_EDITOR_ID) return 'Could not open in the default editor.';
  return 'Could not open in the selected editor.';
}

/** Toast for an invalid editor id returned by the host (defensive). */
export const OPEN_IN_INVALID_EDITOR_TOAST = 'That editor is no longer available.';

export interface OpenInMenuOptions {
  editors: readonly OpenInEditor[];
  defaultEditorId: string;
  revealLabel: string;
}

/**
 * Overflow menu for the viewer's Open in editor button: every available editor
 * (system default included) plus the reveal action. Pure descriptors; the
 * component attaches icons and handlers.
 */
export function openInMenuSections(options: OpenInMenuOptions): MenuSectionSpec[] {
  const available = offeredEditors(options.editors);
  const editorItems: MenuItemSpec[] = available.map((editor) => ({
    id: editorMenuId(editor.id),
    label:
      editor.id === SYSTEM_EDITOR_ID ? 'Open in default app' : `Open in ${editor.label}`,
    description:
      editor.id === options.defaultEditorId
        ? 'Default editor for Open in editor'
        : `Open in ${editor.label}`,
    enabled: true,
  }));
  return [
    { id: 'editors', label: 'Open in', items: editorItems },
    ...terminalMenuSections(options.editors),
    {
      id: 'system',
      items: [
        {
          id: 'reveal',
          label: options.revealLabel,
          description: 'Show in the system file manager',
          enabled: true,
        },
      ],
    },
  ];
}

export interface QuickOpenMenuOptions {
  editors: readonly OpenInEditor[];
  revealLabel: string;
}

/**
 * Quick Open row context menu: `Open` (viewer), `Open in editor` (the default
 * editor) and the reveal action. No submenus, so the compact menu stays
 * keyboard-friendly; the viewer overflow lists every installed editor.
 */
export function quickOpenMenuSections(options: QuickOpenMenuOptions): MenuSectionSpec[] {
  const defaultId = defaultOpenInEditor(options.editors);
  return [
    {
      id: 'open',
      items: [
        {
          id: 'file-open',
          label: 'Open',
          description: 'Open in the read-only viewer',
          enabled: true,
        },
        {
          id: 'file-open-editor',
          label: preferredEditor(options.editors) ? quickOpenEditorLabel(options.editors) : 'Open in editor',
          description:
            defaultId === SYSTEM_EDITOR_ID
              ? 'Open in the system default editor'
              : `Open in ${editorLabel(options.editors, defaultId)}`,
          enabled: true,
        },
      ],
    },
    ...terminalMenuSections(options.editors),
    {
      id: 'system',
      items: [
        {
          id: 'file-reveal',
          label: options.revealLabel,
          description: 'Show in the system file manager',
          enabled: true,
        },
      ],
    },
  ];
}

/** Never display raw shell results, file names or executable paths. */
export function selectionNotice(value: unknown): string | undefined {
  if (value === 'selection_unconfirmed') {
    return 'Your file manager may have opened the folder without highlighting the item.';
  }
}
