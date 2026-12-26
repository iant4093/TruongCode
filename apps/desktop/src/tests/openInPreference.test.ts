// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { OpenInEditor } from '../contract';
import {
  editorInventory, EXTERNAL_EDITOR_KEY, savedExternalEditor, saveExternalEditor,
} from '../lib/editorPreference';
import {
  defaultOpenInEditor, openInButtonLabel, openInButtonTitle, openInMenuSections, quickOpenMenuSections,
} from '../lib/openIn';

const ready = (id: string, label = id): OpenInEditor => ({ id, label, available: true });
const installed = [ready('system'), ready('vscode'), ready('zed'), ready('sublime'),
  ready('pwsh', 'PowerShell 7'), { ...ready('cursor'), available: false }];

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

describe('device editor preference', () => {
  it.each(['zed', 'sublime', 'vscode'] as const)('gives every primary action the same %s choice', (choice) => {
    expect(saveExternalEditor(installed, choice)).toBe(true);
    expect(savedExternalEditor()).toBe(choice);
    const editors = editorInventory(installed, savedExternalEditor());
    expect(defaultOpenInEditor(editors)).toBe(choice);
    const expected = { zed: 'Zed', sublime: 'Sublime Text', vscode: 'VS Code' }[choice];
    expect(openInButtonLabel(editors)).toBe('Open in ' + expected);
    expect(openInButtonTitle(editors)).toBe('Open in editor — ' + expected);
    const options = { editors, defaultEditorId: choice, revealLabel: 'Reveal in Finder' };
    const quick = quickOpenMenuSections(options).flatMap((s) => s.items);
    expect(quick.find(({ id }) => id === 'file-open-editor')).toMatchObject({
      label: 'Open in ' + expected, description: 'Open in ' + expected,
    });
    const menu = openInMenuSections(options).flatMap((s) => s.items);
    expect(menu.filter((r) => r.description?.startsWith('Default editor')).map((r) => r.id)).toEqual(['editor:' + choice]);
    expect(menu.map(({ id }) => id)).toContain('terminal:pwsh');
    expect(menu.map(({ id }) => id)).toContain('editor:system');
    expect(saveExternalEditor(editors, 'auto')).toBe(true);
    expect(localStorage.getItem(EXTERNAL_EDITOR_KEY)).toBeNull();
    expect(defaultOpenInEditor(editorInventory(editors, savedExternalEditor()))).toBe('vscode');
    expect(defaultOpenInEditor(editors)).toBe(choice);
  });

  it.each(['', 'system', 'pwsh', 'terminal', 'Cursor', 'VSCODE', '__proto__', 'constructor', 'zed ', 'x/y', 'zed.exe'])(
    'ignores an unsupported stored choice %j and refuses to save it', (value) => {
      localStorage.setItem(EXTERNAL_EDITOR_KEY, value);
      expect(savedExternalEditor()).toBeNull();
      expect(saveExternalEditor(installed, 'zed')).toBe(true);
      expect(saveExternalEditor(installed, value)).toBe(false);
      expect(localStorage.getItem(EXTERNAL_EDITOR_KEY)).toBe('zed');
    });

  it('keeps a missing choice for later, without carrying a host flag, label or conflicting id forward', () => {
    const spoof = { ...ready('sublime', 'Code from elsewhere'), preferred: true };
    const rows = [...installed.slice(0, 3), ready('zed'), ready('unknown'), spoof];
    const current = editorInventory(rows, 'zed');
    expect(defaultOpenInEditor(current)).toBe('vscode');
    expect(current.map(({ label }) => label)).toEqual(['System default', 'VS Code', 'Sublime Text']);
    expect(saveExternalEditor(rows, 'zed')).toBe(false);
    expect(saveExternalEditor(installed, 'cursor')).toBe(false);
    expect(saveExternalEditor(installed, 'zed')).toBe(true);
    expect(defaultOpenInEditor(editorInventory([], savedExternalEditor()))).toBe('system');
    expect(defaultOpenInEditor(editorInventory(rows, savedExternalEditor()))).toBe('vscode');
    expect(defaultOpenInEditor(editorInventory(installed, savedExternalEditor()))).toBe('zed');
    expect(defaultOpenInEditor(editorInventory([...Array(33)].map((_, i) => ready(String(i))), null))).toBe('system');
  });

  it('remains automatic without access to device storage', () => {
    const blocked = () => { throw Error('private'); };
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(blocked);
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(blocked);
    vi.spyOn(Storage.prototype, 'removeItem').mockImplementation(blocked);
    expect(savedExternalEditor()).toBeNull();
    expect(saveExternalEditor(installed, 'zed')).toBe(false);
    expect(saveExternalEditor(installed, 'auto')).toBe(false);
  });
});
