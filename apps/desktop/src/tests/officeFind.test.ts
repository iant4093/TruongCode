import { describe, expect, it } from 'vitest';
import type { OfficePreview } from '../contract';
import { searchFile } from '../lib/fileSearch';
import { indexOffice, officePosition } from '../lib/officeFind';
import { validOfficePreview } from '../lib/officePreview';

describe('decoded Office search', () => {
  it('maps literal text to exact, separate blocks and original UTF-16 offsets', () => {
    const preview: OfficePreview = { kind: 'document', truncated: false, sections: [
      { name: 'Document', blocks: [
        { kind: 'heading', text: 'Résumé', level: 2 },
        { kind: 'text', text: '🤝 résumé', level: 0 },
        { kind: 'bullet', text: 'resume', level: 0 },
        { kind: 'table', rows: [['', '', 'Résumé'], ['re', 'sume']] },
      ] },
    ] };
    const index = indexOffice(preview)!;
    const hits = searchFile(index.lines, 'resume');
    expect(hits.count).toBe(4);
    expect(hits.at(1)).toEqual({ line: 2, start: 3, end: 11 });
    expect(officePosition(index, { hits, current: 2 })?.location).toEqual({ section: 0, block: 2 });
    expect(officePosition(index, { hits, current: 3 })?.location)
      .toEqual({ section: 0, block: 3, row: 0, column: 2 });
    expect(officePosition(index, { hits, current: 4 })).toBeNull();
    expect(searchFile(index.lines, 'Document').count).toBe(0);
    expect(searchFile(index.lines, 'resumeresume').count).toBe(0);
  });

  it('keeps every hit addressable through the last cell at both sheet and cell limits', () => {
    const rows = Array.from({ length: 500 }, () => Array<string>(50).fill('a'.repeat(10)));
    const sections: OfficePreview['sections'] = Array.from({ length: 31 }, () => ({ name: 'Other', blocks: [] }));
    sections.push({ name: 'Report', blocks: [{ kind: 'table', rows }] });
    const preview: OfficePreview = { kind: 'spreadsheet', truncated: true, sections };
    expect(validOfficePreview({ name: 'test.xlsx', path: 'test.xlsx', extension: 'xlsx', content: '',
      binary: true, office: preview })).toBe(true);
    const index = indexOffice(preview)!;
    const hits = searchFile(index.lines, 'a');
    expect(hits.count).toBe(250_000);
    const last = officePosition(index, { hits, current: hits.count - 1 });
    expect(last?.label).toBe('Sheet 32, AX500');
    expect(last?.location).toEqual({ section: 31, block: 0, row: 499, column: 49 });
    expect(hits.at(hits.count - 1)).toEqual({ line: 25_000, start: 9, end: 10 });
  });
});
