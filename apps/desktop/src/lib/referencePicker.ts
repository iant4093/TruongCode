import type { LocalReference, LocalReferenceList } from '../contract';
import { CONTEXT_ERRORS } from './localContext';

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

const errors: readonly string[] = [
  ...Object.values(CONTEXT_ERRORS),
  'This reference is unavailable. Check its configuration and permissions.',
  'Choose a readable file or folder inside the reference.',
];

export function referenceError(reason: unknown) {
  return errors.find((message) => reason === message) ?? 'Could not open this reference. Check its configuration and try again.';
}
