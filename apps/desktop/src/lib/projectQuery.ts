import { validProjectNamePath } from './projectNames';
import type { SidebarProject } from './sidebarProjects';

const windowsRoot = /^(?:[A-Za-z]:[\\/]|\\\\|\/\/)/;

/** Only Windows paths treat a pasted backslash as a directory separator.
 * Keep ordinary relative fragments searchable on Windows as well. */
export function projectPathNeedle(path: string, needle: string): string {
  return windowsRoot.test(path) && (windowsRoot.test(needle) || !/^[\\/]/.test(needle))
    ? needle.replaceAll('\\', '/') : needle;
}

/** undefined means an ordinary search, null means a path requiring a
 * manual choice. Return the host's exact string, never a reconstructed path,
 * a display name or the text typed into the switcher. */
export function projectRoot(text: string, projects: readonly SidebarProject[]): string | null | undefined {
  const raw = text.trim();
  const windows = windowsRoot.test(raw);
  if (!windows && !raw.startsWith('/')) return;
  let path = windows ? raw.replaceAll('\\', '/') : raw;
  if (path.endsWith('/') && !/^(?:[A-Za-z]:)?\/$/.test(path) && !path.endsWith('//')) path = path.slice(0, -1);
  if (!validProjectNamePath(path) || (windows && /[<>:"|?*]/.test(path.slice(2)))) return;
  const folded = path.toLowerCase();
  let exact: string | undefined;
  let fallback: string | null | undefined;
  for (const project of projects) {
    if (project.path === path) {
      if (exact) return null;
      exact = project.path;
    } else if (project.path.toLowerCase() === folded) {
      // A differently cased Unix name may be another directory entirely.
      fallback = windows && fallback === undefined ? project.path : null;
    }
  }
  return exact ?? fallback;
}
