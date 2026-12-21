import { describe, expect, it } from 'vitest';
import type { OfficeBlock, OfficePreview, WorkspaceFileContent } from '../contract';
import {
  autoRefreshAllowed, isMediaPreviewKind, previewKindForFile, previewToggleVisible, resolveFileViewMode,
} from '../lib/filePreview';
import { columnLabel, validOfficePreview } from '../lib/officePreview';

function file(extension: string, kind: OfficePreview['kind'], blocks: OfficeBlock[]): WorkspaceFileContent {
  const name = 'Report.' + extension;
  return {
    path: 'reports/' + name, name, extension, language: null, dir: 'reports', size: 555, mtime_ms: 8,
    binary: true, content: '', truncated: false,
    office: { kind, sections: [{ name: kind === 'document' ? 'Document' : 'Budget', blocks }], truncated: true },
  };
}

const p = (text: string): OfficeBlock => ({ kind: 'text', text, level: 0 });
const table = (rows: string[][]): OfficeBlock => ({ kind: 'table', rows });

describe('Office package excerpts', () => {
  it('opens only projected binary documents, uses the stat refresh and keeps raw bytes unavailable', () => {
    const doc = file('DoCx', 'document', [p('One')]);
    for (const input of [doc, file('PPTX', 'presentation', [p('Welcome')]),
      file('xlsx', 'spreadsheet', [table([['=1+2']])])]) {
      expect(previewKindForFile(input)).toBe('office');
    }
    expect(isMediaPreviewKind('office')).toBe(false);
    expect(autoRefreshAllowed('office', 'preview')).toBe(true);
    expect(resolveFileViewMode('office', 'source')).toBe('preview');
    expect(previewToggleVisible('office')).toBe(false);
    for (const invalid of [
      { ...doc, binary: false }, { ...doc, content: 'PK' }, { ...doc, office: undefined },
      { ...doc, path: 'Report.docx' }, { ...doc, extension: 'pptx' },
      file('docm', 'document', [p('Macro')]), file('pptx', 'document', [p('Wrong type')]),
      file('zip', 'document', [p('Archive')]), file('xlsx', 'spreadsheet', [p('Formula')]),
      file('docx', 'document', []),
    ]) expect(previewKindForFile(invalid)).toBe('none');
  });

  it('bounds sparse tables and totals across sheets, including offscreen cells', () => {
    const row = Array<string>(50).fill('x');
    const rows = Array<string[]>(500).fill(row);
    const data = file('xlsx', 'spreadsheet', [table(rows)]);
    expect(validOfficePreview(data)).toBe(true);
    data.office!.sections.push({ name: 'Hidden overflow', blocks: [table([['x']])] });
    expect(validOfficePreview(data)).toBe(false);
    for (const invalid of [
      [table([row.concat('x')])], [table(Array<string[]>(501).fill(['x']))],
      [table([['a']]), table([['b']])], [table([['😀'.repeat(513)]])], [table([[]])],
    ]) expect(validOfficePreview(file('xlsx', 'spreadsheet', invalid))).toBe(false);
    expect([0, 25, 26, 49].map(columnLabel)).toEqual(['A', 'Z', 'AA', 'AX']);
  });

  it('enforces UTF-8 limits for names and text, whole excerpts and paragraph counts', () => {
    const large = p('😀'.repeat(2048));
    const full = Array<OfficeBlock>(32).fill(large);
    expect(validOfficePreview(file('docx', 'document', full))).toBe(true);
    expect(validOfficePreview(file('docx', 'document', [...full, p('!')]))).toBe(false);
    expect(validOfficePreview(file('pptx', 'presentation', full))).toBe(false);
    const slides = file('pptx', 'presentation', [p('Hi')]);
    slides.office!.sections[0]!.name = 'é'.repeat(129);
    expect(validOfficePreview(slides)).toBe(false);
    for (const blocks of [[p('😀'.repeat(2049))], Array<OfficeBlock>(2001).fill(p('A'))]) {
      expect(validOfficePreview(file('docx', 'document', blocks))).toBe(false);
    }
  });

  it('fails closed on malformed data in any part, with section limits per format', () => {
    const data = file('docx', 'document', [p('Hi')]);
    for (const payload of [null, {}, { sections: [null] }, { sections: 'text' },
      ...[null, { kind: 'formula', text: 'test', level: 0 }, p('\0'), p('\ud800'), ['bad'],
        { kind: 'text', text: {}, level: 0 }, { kind: 'table', rows: [null] },
        { kind: 'heading', level: 7, text: 'A' }, { kind: 'bullet', level: 9, text: 'A' },
      ].map(block => ({ ...data.office, sections: [{ name: 'Document', blocks: [p('Good'), block] }] })),
    ]) expect(validOfficePreview({ ...data, office: payload as OfficePreview })).toBe(false);
    for (const [item, limit] of [[data, 1], [file('pptx', 'presentation', [p('Text')]), 100],
      [file('xlsx', 'spreadsheet', [table([['A']])]), 32]] as const) {
      item.office!.sections = Array(limit).fill(item.office!.sections[0]);
      expect(validOfficePreview(item)).toBe(true);
      item.office!.sections.push({ name: 'Additional', blocks: [] });
      expect(validOfficePreview(item)).toBe(false);
    }
  });
});
