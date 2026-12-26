import { expect, it } from 'vitest';
import { isMediaPreviewKind, previewKindByExtension } from '../lib/fileKind';
import { previewKindForFile } from '../lib/filePreview';
import { diagnosticSource } from '../lib/lspDiagnostic';
import type { WorkspaceFileContent } from '../contract';

it('rejects every media format for source navigation, including missing extension hints', async () => {
  for (const type of [
    'png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'svg',
    'mp3', 'wav', 'm4a', 'ogg', 'flac', 'mp4', 'm4v', 'webm', 'mov', 'pdf',
  ]) {
    for (const extension of [type, null]) {
      const name = 'demo.' + type.toUpperCase();
      const file: WorkspaceFileContent = {
        name, extension, path: name, dir: '', binary: false, truncated: false, language: null,
        size: 4, mtime_ms: 1, content: 'text',
      };
      const kind = previewKindByExtension(file);
      expect(isMediaPreviewKind(kind)).toBe(true);
      expect(previewKindForFile(file)).toBe(kind);
      expect(await diagnosticSource(file, name)).toBe(false);
    }
  }
});

it('leaves text kinds available for source navigation and preserves binary exclusions', () => {
  for (const [name, kind] of [['notes.md', 'markdown'], ['a.tsv', 'table'], ['x.mmd', 'mermaid'],
    ['draft.HTML', 'html'], ['a.ts', 'none'], ['sheet.xlsx', 'none'], ['.pdf', 'none']]) {
    const file = { name, extension: null, binary: false };
    expect(previewKindByExtension(file)).toBe(kind);
    expect(previewKindForFile(file)).toBe(kind);
    expect(previewKindByExtension({ ...file, binary: true })).toBe('none');
  }
});
