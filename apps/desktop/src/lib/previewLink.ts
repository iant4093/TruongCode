import { filePoint } from './fileLocation';

// ---------------------------------------------------------------------------
// Safe link handling inside previews
// ---------------------------------------------------------------------------

export type PreviewLinkAction =
  | { kind: 'external'; url: string }
  | { kind: 'file'; path: string }
  | { kind: 'folder'; path: string }
  | { kind: 'anchor' }
  | { kind: 'blocked' };

/**
 * Classify an anchor `href` inside a preview.
 *
 *  * `http:`, `https:` and `mailto:` → `external` (opened through the shared
 *    `openExternalUrl` helper, never by letting the WebView navigate);
 *  * `#fragment` → `anchor` in the current preview;
 *  * a workspace-relative path → `file` (or `folder` for an explicit
 *    trailing slash), resolved against the current file's
 *    directory; `..` may not escape the workspace root and root-absolute,
 *    protocol-relative and backslash paths are blocked;
 *  * every other scheme (`javascript:`, `data:`, `file:`, …) → `blocked`.
 */
export function classifyPreviewLink(href: string, currentPath: string): PreviewLinkAction {
  const raw = href.trim();
  if (raw.length === 0) return { kind: 'blocked' };
  if (raw.startsWith('#')) return { kind: 'anchor' };
  if (/^(https?:|mailto:)/i.test(raw)) return { kind: 'external', url: raw };
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw)) return { kind: 'blocked' };
  if (raw.startsWith('//') || raw.includes('\\')) return { kind: 'blocked' };

  const target = raw.split(/[?#]/, 1)[0] ?? '';
  if (target.length === 0) return { kind: 'anchor' };
  let decoded: string;
  try {
    decoded = decodeURIComponent(target);
  } catch {
    return { kind: 'blocked' };
  }
  if (decoded.startsWith('/') || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(decoded) ||
      /[\\\u0000-\u001f\u007f-\u009f\ud800-\udfff]/u.test(decoded)) return { kind: 'blocked' };

  const folder = decoded.endsWith('/');
  if (folder) {
    // A directory can only carry a literal trailing slash and a leading
    // relative prefix. Never turn a fragment or encoded separator into a file.
    const local = decoded.replace(/^(?:\.\.?\/)+/, '');
    if (target !== href || !target.endsWith('/') || /%(?:2e|2f|5c|25)/i.test(target) ||
        decoded.includes('//') || /(?:^|\/)\.{1,2}\//.test(local) ||
        /[^\p{L}\p{M}\p{N}._ /-]|\p{Default_Ignorable_Code_Point}/u.test(local)) return { kind: 'blocked' };
  }

  const segments = currentPath.split('/').slice(0, -1).filter((part) => part.length > 0);
  for (const part of decoded.split('/')) {
    if (part === '' || part === '.') continue;
    if (part === '..') {
      if (segments.length === 0) return { kind: 'blocked' };
      segments.pop();
      continue;
    }
    segments.push(part);
  }
  const path = segments.join('/');
  if (path.length === 0 || path.length > 4096 || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(path)) {
    return { kind: 'blocked' };
  }
  return folder ? { kind: 'folder', path } : { kind: 'file', path };
}

export type PreviewDestination = PreviewLinkAction
  | { kind: 'line'; path: string; line: number; column?: number; endLine?: number }
  | { kind: 'heading'; path: string; heading: string };

/** Split the fragment before decoding either side. A literal %23 in a local
 * filename must not become a delimiter. Never reinterpret a blocked target,
 * external URL or its query as a local path. */
export function previewDestination(href: string, currentPath: string): PreviewDestination {
  const action = classifyPreviewLink(href, currentPath);
  if (action.kind !== 'anchor' && action.kind !== 'file') return action;
  const raw = href.trim();
  const hash = raw.indexOf('#');
  if (hash === -1 || hash === raw.length - 1) return action;
  let heading: string;
  try {
    heading = decodeURIComponent(raw.slice(hash + 1));
  } catch {
    return { kind: 'blocked' };
  }
  if (/[\u0000-\u001f\u007f-\u009f\ud800-\udfff]/u.test(heading)) return { kind: 'blocked' };
  const path = action.kind === 'file' ? action.path : currentPath;
  // Only an explicit fragment can denote a point in a rendered document.
  // Colons in relative paths and heading names retain their literal meaning.
  if (/^L\d+C\d+$/.test(heading)) {
    const point = filePoint('#' + heading);
    return point ? { kind: 'line', path, line: point.line, column: point.column } : { kind: 'blocked' };
  }
  // Preserve explicit source ranges. Single-line #L0 still means the first line.
  const lines = /^L(\d+)(?:-L?(\d+))?$/.exec(heading);
  if (lines?.[2]) {
    const line = Number(lines[1]);
    const endLine = Number(lines[2]);
    if (line < 1 || endLine < line || endLine > 0xffff_ffff) return { kind: 'blocked' };
    if (endLine > line) return { kind: 'line', path, line, endLine };
  }
  if (lines && Number(lines[1]) <= 0xffff_ffff) {
    return { kind: 'line', path, line: Math.max(1, Number(lines[1])) };
  }
  return { kind: 'heading', path, heading };
}
