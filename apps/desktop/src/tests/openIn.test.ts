import { describe, expect, it } from 'vitest';
import type { OpenInEditor } from '../contract';
import {
  FALLBACK_OPEN_IN_EDITORS,
  OPEN_IN_EDITOR_IDS,
  OPEN_IN_INVALID_EDITOR_TOAST,
  SYSTEM_EDITOR_ID,
  defaultOpenInEditor,
  editorIdFromMenuId,
  editorLabel,
  editorMenuId,
  offeredEditors,
  openInButtonLabel,
  openInButtonTitle,
  openInFailureToast,
  openInMenuSections,
  platformKind,
  quickOpenEditorLabel,
  quickOpenMenuSections,
  revealFailureToast,
  selectionNotice,
  revealLabel,
} from '../lib/openIn';

const SYSTEM: OpenInEditor = { id: 'system', label: 'System default', available: true };
const VSCODE: OpenInEditor = { id: 'vscode', label: 'VS Code', available: true };
const CURSOR: OpenInEditor = { id: 'cursor', label: 'Cursor', available: false };
const ZED: OpenInEditor = { id: 'zed', label: 'Zed', available: true };
const SUBLIME: OpenInEditor = { id: 'sublime', label: 'Sublime Text', available: false };

const ALL: OpenInEditor[] = [SYSTEM, VSCODE, CURSOR, ZED, SUBLIME];
const flat = (sections: ReturnType<typeof openInMenuSections>) =>
  sections.flatMap((section) => section.items);

describe('editor selection', () => {
  it('offers available editors in allowlist order and falls back to system default', () => {
    expect(offeredEditors(ALL).map((editor) => editor.id)).toEqual(['system', 'vscode', 'zed']);
    expect(offeredEditors([CURSOR, SUBLIME])).toEqual([...FALLBACK_OPEN_IN_EDITORS]);
    expect(offeredEditors([])).toEqual([...FALLBACK_OPEN_IN_EDITORS]);
    expect(FALLBACK_OPEN_IN_EDITORS).toEqual([{ id: 'system', label: 'System default', available: true }]);
  });

  it('picks the first installed IDE (VS Code → Cursor → Zed → Sublime) then the system default', () => {
    expect(defaultOpenInEditor(ALL)).toBe('vscode');
    expect(defaultOpenInEditor([SYSTEM, ZED, VSCODE])).toBe('vscode');
    expect(defaultOpenInEditor([SYSTEM, ZED])).toBe('zed');
    expect(defaultOpenInEditor([SYSTEM, { ...CURSOR, available: true }])).toBe('cursor');
    expect(defaultOpenInEditor([SYSTEM, { ...SUBLIME, available: true }])).toBe('sublime');
    // No IDE installed → system default, then any available entry, then system.
    expect(defaultOpenInEditor([SYSTEM, CURSOR])).toBe('system');
    expect(defaultOpenInEditor([{ ...CURSOR, available: true }])).toBe('cursor');
    expect(defaultOpenInEditor([])).toBe('system');
  });

  it('labels the primary action and overflow titles from the default editor', () => {
    expect(openInButtonLabel(ALL)).toBe('Open in VS Code');
    expect(openInButtonTitle(ALL)).toBe('Open in editor — VS Code');
    expect(openInButtonLabel([SYSTEM])).toBe('Open in editor');
    expect(openInButtonTitle([SYSTEM])).toBe('Open in the system default editor');
    expect(openInButtonLabel([SYSTEM, ZED])).toBe('Open in Zed');
    expect(quickOpenEditorLabel(ALL)).toBe('Open in VS Code');
    expect(editorLabel(ALL, 'sublime')).toBe('Sublime Text');
    expect(editorLabel(ALL, 'system')).toBe('System default');
    expect(editorLabel([], 'system')).toBe('System default');
    expect(editorLabel([], 'custom')).toBe('custom');
  });

  it('maps menu ids back to allowlisted editor ids only', () => {
    expect(editorMenuId('vscode')).toBe('editor:vscode');
    expect(editorIdFromMenuId('editor:vscode')).toBe('vscode');
    expect(editorIdFromMenuId('editor:system')).toBe('system');
    expect(editorIdFromMenuId('editor:rm -rf')).toBeNull();
    expect(editorIdFromMenuId('reveal')).toBeNull();
    expect(editorIdFromMenuId('editor:')).toBeNull();
    expect(OPEN_IN_EDITOR_IDS).toEqual(['system', 'vscode', 'cursor', 'zed', 'sublime']);
    expect(SYSTEM_EDITOR_ID).toBe('system');
  });
});

describe('openInMenuSections', () => {
  it('lists available editors with the default marked plus the reveal action', () => {
    const sections = openInMenuSections({ editors: ALL, defaultEditorId: 'vscode', revealLabel: 'Reveal in Finder' });
    expect(sections.map((section) => section.id)).toEqual(['editors', 'system']);
    expect(sections[0]!.label).toBe('Open in');
    const items = flat(sections);
    expect(items.map((item) => item.id)).toEqual([
      'editor:system',
      'editor:vscode',
      'editor:zed',
      'reveal',
    ]);
    expect(items.every((item) => item.enabled)).toBe(true);
    expect(items.find((item) => item.id === 'editor:system')?.label).toBe('Open in default app');
    expect(items.find((item) => item.id === 'editor:vscode')?.label).toBe('Open in VS Code');
    expect(items.find((item) => item.id === 'editor:vscode')?.description).toBe(
      'Default editor for Open in editor',
    );
    expect(items.find((item) => item.id === 'editor:zed')?.description).toBe('Open in Zed');
    expect(items.find((item) => item.id === 'reveal')?.label).toBe('Reveal in Finder');
  });

  it('falls back to the system default when no editors are reported', () => {
    const sections = openInMenuSections({ editors: [], defaultEditorId: 'system', revealLabel: 'Show in File Explorer' });
    const items = flat(sections);
    expect(items.map((item) => item.id)).toEqual(['editor:system', 'reveal']);
    expect(items[0]!.label).toBe('Open in default app');
    expect(items[1]!.label).toBe('Show in File Explorer');
  });
});

describe('quickOpenMenuSections', () => {
  it('offers Open, Open in editor (default editor named in the description) and Reveal', () => {
    const sections = quickOpenMenuSections({ editors: ALL, revealLabel: 'Reveal in Finder' });
    expect(sections.map((section) => section.id)).toEqual(['open', 'system']);
    const items = flat(sections);
    expect(items.map((item) => item.id)).toEqual(['file-open', 'file-open-editor', 'file-reveal']);
    expect(items.map((item) => item.label)).toEqual(['Open', 'Open in editor', 'Reveal in Finder']);
    expect(items[1]!.description).toBe('Open in VS Code');
    expect(items.every((item) => item.enabled)).toBe(true);
  });

  it('describes the system default when no IDE is installed', () => {
    const items = flat(quickOpenMenuSections({ editors: [SYSTEM, CURSOR], revealLabel: 'Reveal in file manager' }));
    expect(items.find((item) => item.id === 'file-open-editor')?.description).toBe(
      'Open in the system default editor',
    );
    expect(items.find((item) => item.id === 'file-reveal')?.label).toBe('Reveal in file manager');
  });
});

describe('platform labels and status copy', () => {
  it('buckets user agents into mac / windows / other', () => {
    expect(platformKind('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)')).toBe('mac');
    expect(platformKind('Mozilla/5.0 (Windows NT 10.0; Win64; x64)')).toBe('windows');
    expect(platformKind('Mozilla/5.0 (X11; Linux x86_64)')).toBe('other');
    expect(platformKind('')).toBe('other');
  });

  it('uses platform-specific reveal wording and honest short failure toasts', () => {
    expect(revealLabel('mac')).toBe('Reveal in Finder');
    expect(revealLabel('windows')).toBe('Show in File Explorer');
    expect(revealLabel('other')).toBe('Reveal in file manager');
    expect(revealFailureToast('mac')).toBe('Could not reveal in Finder.');
    expect(revealFailureToast('windows')).toBe('Could not show in File Explorer.');
    expect(revealFailureToast('other')).toBe('Could not reveal in the file manager.');
    expect(openInFailureToast('system')).toBe('Could not open in the default editor.');
    expect(openInFailureToast('vscode')).toBe('Could not open in the selected editor.');
    expect(openInFailureToast('')).toBe('Could not open in the selected editor.');
    expect(OPEN_IN_INVALID_EDITOR_TOAST).toBe('That editor is no longer available.');
  });
});

it('reports only an explicit partial selection without echoing native paths', () => {
  expect(selectionNotice('selection_unconfirmed')).toContain('without highlighting');
  for (const raw of [null, undefined, false, 'explorer.exe', 'selection_unconfirmed ', { path: '/private' }]) {
    expect(selectionNotice(raw)).toBeUndefined();
  }
});
