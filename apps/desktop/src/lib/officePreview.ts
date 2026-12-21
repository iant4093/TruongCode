import type { OfficePreview, WorkspaceFileContent } from '../contract';

export type PreviewFile = Pick<WorkspaceFileContent, 'name' | 'extension' | 'binary'> &
  Partial<Pick<WorkspaceFileContent, 'office' | 'path' | 'content'>>;

const MAX_BLOCKS = 2_000;
const MAX_ROWS = 500;
const MAX_COLUMNS = 50;
const MAX_CELLS = 25_000;
const MAX_BYTES = 256 * 1024;
const BLOCK_BYTES = 8 * 1024;
const CELL_BYTES = 2 * 1024;

function kindFor(extension: string): OfficePreview['kind'] | undefined {
  switch (extension) {
    case 'docx': return 'document';
    case 'pptx': return 'presentation';
    case 'xlsx': return 'spreadsheet';
  }
}

/** Check the host's bounded text projection. The viewer never opens the
 * archive, follows relationships or evaluates formulas. */
export function validOfficePreview(file: PreviewFile): boolean {
  const preview = file.office;
  if (!preview || file.binary !== true || file.content !== '' || typeof file.name !== 'string' ||
      typeof file.path !== 'string' || file.path.split('/').at(-1) !== file.name) return false;
  const suffix = /\.([a-z]+)$/i.exec(file.name)?.[1].toLowerCase();
  if (!suffix || typeof file.extension !== 'string' || file.extension.toLowerCase() !== suffix) return false;
  const kind = kindFor(suffix);
  if (!kind || preview.kind !== kind || typeof preview.truncated !== 'boolean') return false;
  const max = kind === 'document' ? 1 : kind === 'spreadsheet' ? 32 : 100;
  if (!Array.isArray(preview.sections) || !preview.sections.length || preview.sections.length > max) return false;

  const encoder = new TextEncoder();
  let bytes = 0;
  let blocks = 0;
  let cells = 0;
  function text(value: string, limit: number) {
    if (typeof value !== 'string' || value.length > limit ||
        /[\u0000-\u0008\u000b\u000c\u000e-\u001f\ud800-\udfff]/u.test(value)) return false;
    const size = encoder.encode(value).length;
    bytes += size;
    return size <= limit && bytes <= MAX_BYTES;
  }
  for (const section of preview.sections) {
    if (!section || !Array.isArray(section.blocks)) return false;
    if (kind === 'document') {
      if (section.name !== 'Document') return false;
    } else if (!text(section.name, 256) || !section.name.trim()) return false;
    blocks += section.blocks.length;
    if (blocks > MAX_BLOCKS || (kind === 'spreadsheet' && section.blocks.length > 1)) return false;

    for (const block of section.blocks) {
      if (!block) return false;
      if (block.kind === 'table') {
        if (!Array.isArray(block.rows) || !block.rows.length || block.rows.length > MAX_ROWS) return false;
        for (const row of block.rows) {
          if (!Array.isArray(row) || !row.length || row.length > MAX_COLUMNS) return false;
          cells += row.length;
          if (cells > MAX_CELLS) return false;
          for (const cell of row) if (!text(cell, CELL_BYTES)) return false;
        }
      } else {
        if (kind === 'spreadsheet' || !text(block.text, BLOCK_BYTES) || !Number.isInteger(block.level)) return false;
        if (block.kind === 'heading') {
          if (block.level < 1 || block.level > 6) return false;
        } else if (block.kind === 'bullet') {
          if (block.level < 0 || block.level > 8) return false;
        } else if (block.kind !== 'text' || block.level !== 0) return false;
      }
    }
  }
  return blocks > 0;
}

export function columnLabel(index: number): string {
  if (!Number.isInteger(index) || index < 0 || index >= MAX_COLUMNS) return '';
  let label = '';
  for (let n = index + 1; n > 0; n = Math.floor((n - 1) / 26)) {
    label = String.fromCharCode(65 + (n - 1) % 26) + label;
  }
  return label;
}
