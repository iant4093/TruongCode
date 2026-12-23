import type { ReviewFile } from '../contract';

export const MAX_REVIEW_PATH_QUERY = 512;

function folded(path: string) {
  return path.replaceAll('\\', '/').normalize('NFC').toLowerCase();
}

/** The file list is a local view over the ordered Review. Do not project
 * its filter onto the selected diff, code Find, counts, or patch actions. */
export function reviewPaths(
  ordered: readonly ReviewFile[],
  selected: ReviewFile | null,
  input: string,
) {
  const query = folded(input.slice(0, MAX_REVIEW_PATH_QUERY).trim());
  const files = query
    ? ordered.filter((file) =>
      folded(file.path).includes(query) || (!!file.old_path && folded(file.old_path).includes(query)))
    : ordered;
  const index = selected ? files.indexOf(selected) : -1;
  const count = files.length;
  return {
    files,
    index,
    active: !!query,
    outside: !!selected && index < 0,
    // If the selected path is filtered out, enter from the matching edge.
    previous: files[index <= 0 ? count - 1 : index - 1] ?? null,
    next: files[index + 1 === count ? 0 : index + 1] ?? null,
  };
}
