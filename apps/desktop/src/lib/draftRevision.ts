/** Only this opaque generation is shared with the coordination database.
 * Text and chat identifiers stay in the existing, bounded history record. */
export const DRAFT_REVISION = /^dc-[a-f0-9]{32}$/;

export function newDraftRevision(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return 'dc-' + Array.from(bytes, n => n.toString(16).padStart(2, '0')).join('');
}

/** Valid only for the synchronous part of a named draft transaction. */
export interface DraftReceipt {
  matches: (wire: string | null) => boolean;
  written: (wire: string, revision: string) => void;
}
