// T17 Quick Open + read-only viewer helpers (pure).
import { describe, expect, it } from 'vitest';
import {
  fileMatchParts,
  formatFileSize,
  quickOpenCountLabel,
  quickOpenEmptyLabel,
  quickOpenOptionId,
  splitFileLines,
  viewerLanguageLabel,
} from '../lib/files';
import type { WorkspaceFileContent, WorkspaceFileMatch } from '../contract';

const file = (overrides: Partial<WorkspaceFileContent> = {}): WorkspaceFileContent => ({
  path: 'src/App.tsx',
  name: 'App.tsx',
  dir: 'src',
  extension: 'tsx',
  language: 'TypeScript',
  size: 128,
  mtime_ms: 1_700_000_000_000,
  truncated: false,
  binary: false,
  content: 'one\ntwo\nthree\n',
  ...overrides,
});

const match = (overrides: Partial<WorkspaceFileMatch> = {}): WorkspaceFileMatch => ({
  path: 'src/App.tsx',
  name: 'App.tsx',
  dir: 'src',
  ...overrides,
});

describe('T17 Quick Open / viewer helpers', () => {
  it('formats file sizes for the viewer header', () => {
    expect(formatFileSize(0)).toBe('0 B');
    expect(formatFileSize(512)).toBe('512 B');
    expect(formatFileSize(1024)).toBe('1.0 KB');
    expect(formatFileSize(1536)).toBe('1.5 KB');
    expect(formatFileSize(512 * 1024)).toBe('512 KB');
    expect(formatFileSize(2 * 1024 * 1024)).toBe('2.0 MB');
    expect(formatFileSize(Number.NaN)).toBe('0 B');
  });

  it('splits viewer content into numbered lines without a phantom trailing line', () => {
    expect(splitFileLines('one\ntwo\nthree\n')).toEqual(['one', 'two', 'three']);
    expect(splitFileLines('one\ntwo')).toEqual(['one', 'two']);
    expect(splitFileLines('one\n\ntwo\n')).toEqual(['one', '', 'two']);
    expect(splitFileLines('')).toEqual(['']);
    expect(splitFileLines('crlf\r\nlines\r\n')).toEqual(['crlf', 'lines']);
    // indentation / whitespace stays byte-for-byte in each line
    expect(splitFileLines('  indented\n\ttabbed\n')).toEqual(['  indented', '\ttabbed']);
  });

  it('labels languages with sensible fallbacks', () => {
    expect(viewerLanguageLabel(file())).toBe('TypeScript');
    expect(viewerLanguageLabel(file({ language: null, extension: 'md' }))).toBe('MD');
    expect(viewerLanguageLabel(file({ language: null, extension: null }))).toBe('Plain text');
    expect(viewerLanguageLabel(null)).toBe('Plain text');
  });

  it('formats Quick Open counts and empty states', () => {
    expect(quickOpenCountLabel(0, '')).toBe('0 workspace files');
    expect(quickOpenCountLabel(1, '')).toBe('1 workspace file');
    expect(quickOpenCountLabel(12, '')).toBe('12 workspace files');
    expect(quickOpenCountLabel(3, 'App')).toBe('3 files matching “App”');
    expect(quickOpenCountLabel(1, '  README  ')).toBe('1 file matching “README”');
    expect(quickOpenEmptyLabel('')).toBe('This workspace has no searchable files.');
    expect(quickOpenEmptyLabel('zzz')).toBe('No files match “zzz”');
  });

  it('splits match rows into display name/directory and stable option ids', () => {
    expect(fileMatchParts(match())).toEqual({ dir: 'src/', name: 'App.tsx' });
    expect(fileMatchParts(match({ path: 'README.md', name: 'README.md', dir: '' }))).toEqual({
      dir: '',
      name: 'README.md',
    });
    expect(quickOpenOptionId(0)).toBe('quick-open-option-0');
    expect(quickOpenOptionId(7)).toBe('quick-open-option-7');
  });
});
