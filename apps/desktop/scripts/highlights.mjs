// Only commit subjects reach the CLI. Keep this job output on a single
// line and well within the size of a Windows environment variable.
export function releaseHighlights(log) {
  const items = new Set();
  for (const raw of log.split('\0', 60)) {
    if (/[\p{Cc}\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/u.test(raw)) continue;
    const title = raw.trim().replace(/\s+/gu, ' ');
    if (!title || /^(?:merge|wip|bump version)\b/i.test(title)) continue;
    const chars = [...title];
    const item = chars.length > 200 ? chars.slice(0, 199).join('') + '…' : title;
    if (items.has(item)) continue;
    if (Buffer.byteLength(JSON.stringify([...items, item])) > 8192) break;
    items.add(item);
  }
  return items.size ? [...items] : ['Maintenance release'];
}
