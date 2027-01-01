/** A device-local description of this executable, independent of the update feed. */
export interface InstalledRelease {
  version: string;
  items: readonly string[];
}

export const stableRelease = /^(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})$/;

export function readHighlights(version: string | null, encoded: unknown): InstalledRelease | null {
  // CI packages at most 8 KiB of subjects. Base64 keeps arbitrary commit
  // text out of the JavaScript bundler's code and placeholder transforms.
  if (!version || !stableRelease.test(version) || typeof encoded !== 'string' || !encoded ||
      encoded.length > 11264 || !/^[a-z0-9+/]+={0,2}$/i.test(encoded)) return null;
  try {
    const bytes = Uint8Array.from(atob(encoded), ch => ch.charCodeAt(0));
    const record = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
    if (record?.version !== version || !Array.isArray(record.items)) return null;
    const items: unknown[] = record.items;
    if (!items.length || items.length > 60 || new Set(items).size !== items.length ||
        new TextEncoder().encode(JSON.stringify(items)).length > 8192) return null;
    const titles: string[] = [];
    for (const title of items) {
      if (typeof title !== 'string' || !title.trim() || title !== title.trim() || [...title].length > 200 ||
          /[\p{Cc}\p{Cs}\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/u.test(title)) return null;
      titles.push(title);
    }
    return { version, items: titles };
  } catch {
    return null;
  }
}

export function installedHighlights(version: string | null) {
  return import.meta.env.PROD ? readHighlights(version, import.meta.env.VITE_TRUONGCODE_INSTALLED) : null;
}
