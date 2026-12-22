import type { ReferenceManagement } from '../contract';
import { CONTEXT_ERRORS } from './localContext';
import { validReferenceName, visibleReferences } from './referencePicker';

export const REFERENCE_CHANGED = 'Reference settings changed. Refresh and try again.';
export const REFERENCE_SAVE_ERROR = 'Could not save the reference settings.';

const ticketShape = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const safeErrors: readonly string[] = [
  REFERENCE_CHANGED,
  REFERENCE_SAVE_ERROR,
  'Choose a different reference name.',
  'Choose a visible local folder without links.',
  'This reference is unavailable. Check its configuration and permissions.',
  CONTEXT_ERRORS.busy,
  CONTEXT_ERRORS.changed,
];

export function managementError(reason: unknown) {
  return safeErrors.find((message) => message === reason) ?? REFERENCE_SAVE_ERROR;
}

// A stale or malformed list may never turn a project name into a removable
// global one. Keep the revision in memory and out of labels and attributes.
export function managementCatalog(value: ReferenceManagement): ReferenceManagement | null {
  const visible = visibleReferences(value);
  if (!visible || typeof value.ticket !== 'string' || !ticketShape.test(value.ticket) ||
      !Array.isArray(value.removable) || value.removable.length > 256) return null;
  const globalNames = new Set<string>();
  const seen = new Set<string>();
  const ambiguous = new Set<string>();
  for (const { name, scope } of visible.references) {
    if (scope === 'global') globalNames.add(name);
    const key = name.toLowerCase();
    if (seen.has(key)) ambiguous.add(key);
    seen.add(key);
  }
  if (value.removable.some((name) => !globalNames.delete(name) || ambiguous.has(name.toLowerCase()))) return null;
  return { ...visible, ticket: value.ticket, removable: [...value.removable] };
}

export function canAddReference(catalog: ReferenceManagement, name: string) {
  const term = name.toLowerCase();
  return validReferenceName(name) && !catalog.references.some((row) => row.name.toLowerCase() === term);
}
