import type { LocalReference, LocalReferenceList, ReadLocalContext } from '../contract';
import { CONTEXT_ERRORS, contextError, MAX_CONTEXT_BYTES } from './localContext';

const textSize = new TextEncoder();

// Mirror the native name grammar. In particular, never trim or truncate a
// typed alias into a different, possibly hidden, reference.
export function validReferenceName(name: string) {
  return name.length > 0 && name.length <= 80 && !/^[.-]/.test(name) &&
    /^[\p{Alphabetic}\p{N}._-]+$/u.test(name) && !/\p{Default_Ignorable_Code_Point}/u.test(name) &&
    textSize.encode(name).length <= 80;
}

// Descriptions are optional, project-authored labels. Treat them as plain
// text only, and leave path-like or visually misleading metadata out.
function safeDescription(value: unknown): string | null {
  if (typeof value !== 'string' || value.length > 512 || textSize.encode(value).length > 512 ||
      /[\p{C}\p{Zl}\p{Zp}<>\\/]|\p{Default_Ignorable_Code_Point}|(?:^|\s)[a-z][\w+.-]*:\S/iu.test(value)) return null;
  return value.trim() || null;
}

export function visibleReferences(list: LocalReferenceList): LocalReferenceList | null {
  if (!list || !Array.isArray(list.references) || list.references.length > 512 ||
      !Number.isSafeInteger(list.omitted) || list.omitted < 0 || list.omitted > 512) return null;
  const seen = new Set<string>();
  const references: LocalReference[] = [];
  for (const row of list.references) {
    if (!row || typeof row.name !== 'string' || !validReferenceName(row.name) || seen.has(row.name) ||
        (row.scope !== 'global' && row.scope !== 'project') ||
        Object.keys(row).some((key) => key !== 'name' && key !== 'scope' && key !== 'description')) return null;
    seen.add(row.name);
    references.push({ name: row.name, scope: row.scope, description: safeDescription(row.description) });
  }
  return { references, omitted: list.omitted };
}

export function filterReferences(rows: readonly LocalReference[], query: string) {
  const term = query.trim().toLowerCase();
  if (!term) return rows;
  return rows.filter(({ name, description, scope }) => name.toLowerCase().includes(term) ||
    scope.includes(term) || description?.toLowerCase().includes(term));
}

const MAX_LINES = 200;
const MAX_EXCERPT_BYTES = 16 * 1024;

interface ReferenceLines {
  first: number;
  last: number;
  suffix: string;
}

/** The native selector accepts ASCII, one-based closed ranges. Do not trim
 * or coerce a malformed selection into a different line or the whole file. */
export function referenceLines(input: string): ReferenceLines | null {
  const match = /^#?([1-9][0-9]{0,6})(?:-([1-9][0-9]{0,6}))?$/.exec(input);
  if (!match) return null;
  const first = Number(match[1]);
  const last = Number(match[2] ?? first);
  if (last < first || last > MAX_CONTEXT_BYTES || last - first >= MAX_LINES) return null;
  return { first, last, suffix: '#' + first + (last === first ? '' : '-' + last) };
}

/** A host that only supports whole-file picks might ignore lineRange.
 * Require both the canonical display label and exactly the selected lines.
 * Native code checks the complete source, permissions and formatted budget. */
export function matchesReferenceLines(file: ReadLocalContext, range: ReferenceLines) {
  if (!file || typeof file.data !== 'string' || file.data.length > MAX_EXCERPT_BYTES ||
      file.size > MAX_EXCERPT_BYTES || contextError(file, false) ||
      Object.keys(file).some((key) => !['name', 'data', 'media_type', 'size'].includes(key))) return false;
  const { suffix, first, last } = range;
  if (!file.name.endsWith(suffix)) return false;
  const base = file.name.slice(0, -suffix.length);
  if (!base || base.startsWith('.') || /[:#*?<>"|\u2060-\u206f]/u.test(base)) return false;
  if (/[\r\u061c\u200b-\u200f\u2028-\u202e\u2066-\u2069\ufeff]/u.test(file.data)) return false;
  const rows = file.data.split('\n', MAX_LINES + 2);
  if (rows.pop() !== '' || rows.length !== last - first + 1) return false;
  return rows.every((row, index) => row.startsWith((first + index) + ': '));
}

const errors: readonly string[] = [
  ...Object.values(CONTEXT_ERRORS),
  'Choose up to 200 lines and 16 KiB from a file up to 1 MiB.',
  'These lines are outside the file. Check the range.',
  'Use NAME/file#7 or NAME/file#7-12 with up to 200 lines.',
  'Choose a text file for a line selection.',
  'This reference is unavailable. Check its configuration and permissions.',
  'Choose a readable file or folder inside the reference.',
];

export function referenceError(reason: unknown) {
  return errors.find((message) => reason === message) ?? 'Could not open this reference. Check its configuration and try again.';
}
