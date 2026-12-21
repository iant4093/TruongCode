import type { OfficePreview } from '../contract';
import type { FileFindPosition } from './fileSearch';
import { columnLabel } from './officePreview';

interface Location {
  section: number;
  block: number;
  row?: number;
  column?: number;
}

export interface OfficeIndex {
  preview: OfficePreview;
  lines: string[];
  locations: Location[];
}

export interface OfficeFindPosition extends FileFindPosition {
  index: OfficeIndex;
  location: Location;
  label: string;
}

/** Only run on the validated, bounded Office projection. Each block or saved
 * cell is a separate search unit. Sheet labels, gutters, notices and synthetic
 * separators never participate, even for sections that aren't mounted. */
export function indexOffice(preview: OfficePreview): OfficeIndex | null {
  const lines: string[] = [];
  const locations: Location[] = [];
  preview.sections.forEach(({ blocks }, section) => {
    blocks.forEach((part, block) => {
      if (part.kind === 'table') {
        part.rows.forEach((values, row) => values.forEach((value, column) => {
          if (!value) return;
          lines.push(value);
          locations.push({ section, block, row, column });
        }));
      } else if (part.text) {
        lines.push(part.text);
        locations.push({ section, block });
      }
    });
  });
  return lines.some((line) => line.trim()) ? { preview, lines, locations } : null;
}

export function officePosition(index: OfficeIndex, position: FileFindPosition): OfficeFindPosition | null {
  const hit = position.hits.at(position.current);
  const location = hit && index.locations[hit.line - 1];
  if (!location) return null;
  const { section, block, row, column } = location;
  const { kind } = index.preview;
  const place = kind === 'spreadsheet' ? 'Sheet ' + (section + 1) :
    kind === 'presentation' ? 'Slide ' + (section + 1) : 'Document';
  const target = row === undefined || column === undefined ? 'block ' + (block + 1) :
    kind === 'spreadsheet' ? columnLabel(column) + (row + 1) :
      'row ' + (row + 1) + ', column ' + (column + 1);
  return { index, ...position, location, label: place + ', ' + target };
}
