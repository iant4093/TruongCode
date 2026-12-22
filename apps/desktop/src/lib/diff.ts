// Unified-diff parsing and side-by-side alignment for the inspector.
//
// Mutating Rust tools emit a standard unified diff (via `similar`'s
// `TextDiff::unified_diff()`): optional `---` / `+++` file headers,
// `@@ -old,count +new,count @@` hunks, ` `/`-`/`+` lines and
// `\ No newline at end of file` markers. The frontend never computes diffs;
// it only lays the runtime's unified string out in two aligned columns.
//
// Everything in this module is pure and deterministic so the alignment rules
// are covered by Vitest without a DOM.

export type DiffLineKind = 'context' | 'add' | 'remove';

/** One parsed line inside a hunk. */
export interface DiffHunkLine {
  kind: DiffLineKind;
  /** Line content without the leading marker. */
  text: string;
  /** Old-file line number (`null` for additions). */
  oldLine: number | null;
  /** New-file line number (`null` for removals). */
  newLine: number | null;
  /** `\ No newline at end of file` follows this line. */
  noNewline: boolean;
}

/** One `@@ … @@` hunk. */
export interface DiffHunk {
  /** Full raw hunk header (`@@ -1,4 +1,4 @@`). */
  header: string;
  /** Optional trailing section heading (`fn main()`). */
  section: string;
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  lines: DiffHunkLine[];
}

/** One file section of a unified diff. */
export interface DiffFile {
  /** Old path with any `a/` prefix removed; `null` for `/dev/null` (created). */
  oldPath: string | null;
  /** New path with any `b/` prefix removed; `null` for `/dev/null` (deleted). */
  newPath: string | null;
  hunks: DiffHunk[];
  additions: number;
  deletions: number;
}

/** One side of a side-by-side row. */
export interface SideLine {
  lineNumber: number | null;
  text: string;
  kind: DiffLineKind;
  noNewline: boolean;
}

/** One aligned side-by-side row: old column + new column. */
export interface SideBySideRow {
  /** `change` pairs a removal with an addition; `add`/`remove` have one empty side. */
  kind: 'context' | 'change' | 'add' | 'remove';
  old: SideLine | null;
  new: SideLine | null;
}

/** One hunk laid out for the side-by-side inspector table. */
export interface SideBySideHunk {
  header: string;
  section: string;
  rows: SideBySideRow[];
}

/** One file laid out for the side-by-side inspector table. */
export interface SideBySideFile {
  oldPath: string | null;
  newPath: string | null;
  additions: number;
  deletions: number;
  hunks: SideBySideHunk[];
}

const HUNK_HEADER = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(.*)$/;

function stripQuotes(value: string): string {
  if (value.length >= 2 && value.startsWith('"') && value.endsWith('"')) {
    return value.slice(1, -1);
  }
  return value;
}

/** Normalize a `---` / `+++` path token into a display path. */
function normalizeDiffPath(raw: string): string | null {
  let value = raw.trim();
  // Standard unified diffs may append a tab + timestamp after the path.
  const tab = value.indexOf('\t');
  if (tab >= 0) {
    value = value.slice(0, tab);
  }
  value = stripQuotes(value.trim());
  if (value === '/dev/null') {
    return null;
  }
  if (value.startsWith('a/') || value.startsWith('b/')) {
    value = value.slice(2);
  }
  return value.length > 0 ? value : null;
}

function emptyFile(oldPath: string | null, newPath: string | null): DiffFile {
  return { oldPath, newPath, hunks: [], additions: 0, deletions: 0 };
}

/**
 * Parse a unified diff into file sections, hunks and line-addressed entries.
 *
 * The parser is intentionally forgiving: header-only file sections (created or
 * deleted empty files), headerless hunks, missing `,count` defaults, CRLF input
 * and unmarked empty context lines are all accepted. Unknown preamble lines
 * (`diff --git`, `index …`) are skipped.
 */
export function parseUnifiedDiff(diff: string): DiffFile[] {
  if (typeof diff !== 'string' || diff.length === 0) {
    return [];
  }
  const lines = diff.replace(/\r\n?/g, '\n').split('\n');
  const files: DiffFile[] = [];
  let current: DiffFile | null = null;
  let index = 0;

  const ensureFile = (): DiffFile => {
    if (!current) {
      current = emptyFile(null, null);
      files.push(current);
    }
    return current;
  };

  while (index < lines.length) {
    const line = lines[index];

    // File header: `--- old` immediately followed by `+++ new`.
    if (
      line.startsWith('--- ') &&
      index + 1 < lines.length &&
      lines[index + 1].startsWith('+++ ')
    ) {
      current = emptyFile(
        normalizeDiffPath(line.slice(4)),
        normalizeDiffPath(lines[index + 1].slice(4)),
      );
      files.push(current);
      index += 2;
      continue;
    }

    if (line.startsWith('@@')) {
      const match = HUNK_HEADER.exec(line);
      if (!match) {
        index += 1;
        continue;
      }
      const file = ensureFile();
      const hunk: DiffHunk = {
        header: line.trimEnd(),
        section: (match[5] ?? '').trim(),
        oldStart: Number(match[1]),
        oldCount: match[2] === undefined ? 1 : Number(match[2]),
        newStart: Number(match[3]),
        newCount: match[4] === undefined ? 1 : Number(match[4]),
        lines: [],
      };
      index += 1;

      let oldSeen = 0;
      let newSeen = 0;
      let oldLine = hunk.oldStart;
      let newLine = hunk.newStart;

      const markNoNewline = (): void => {
        const previous = hunk.lines[hunk.lines.length - 1];
        if (previous) {
          previous.noNewline = true;
        }
      };

      while (index < lines.length) {
        if (oldSeen >= hunk.oldCount && newSeen >= hunk.newCount) {
          break;
        }
        const lineText = lines[index];
        if (lineText.startsWith('\\')) {
          markNoNewline();
          index += 1;
          continue;
        }
        if (lineText.startsWith('+')) {
          hunk.lines.push({
            kind: 'add',
            text: lineText.slice(1),
            oldLine: null,
            newLine: newLine++,
            noNewline: false,
          });
          newSeen += 1;
          index += 1;
          continue;
        }
        if (lineText.startsWith('-')) {
          hunk.lines.push({
            kind: 'remove',
            text: lineText.slice(1),
            oldLine: oldLine++,
            newLine: null,
            noNewline: false,
          });
          oldSeen += 1;
          index += 1;
          continue;
        }
        if (lineText.startsWith(' ')) {
          hunk.lines.push({
            kind: 'context',
            text: lineText.slice(1),
            oldLine: oldLine++,
            newLine: newLine++,
            noNewline: false,
          });
          oldSeen += 1;
          newSeen += 1;
          index += 1;
          continue;
        }
        if (lineText.length === 0 && index + 1 < lines.length && oldSeen < hunk.oldCount && newSeen < hunk.newCount) {
          // Some diff producers (and hand-written patches) omit the leading
          // space of an empty context line. The final empty split token is
          // just a terminator, even if a truncated hunk expects more context.
          // A real unmarked blank has its own newline.
          hunk.lines.push({
            kind: 'context',
            text: '',
            oldLine: oldLine++,
            newLine: newLine++,
            noNewline: false,
          });
          oldSeen += 1;
          newSeen += 1;
          index += 1;
          continue;
        }
        break;
      }

      // A `\ No newline at end of file` marker may trail the last line after
      // both hunk counts are already satisfied.
      while (index < lines.length && lines[index].startsWith('\\')) {
        markNoNewline();
        index += 1;
      }

      for (const entry of hunk.lines) {
        if (entry.kind === 'add') {
          file.additions += 1;
        } else if (entry.kind === 'remove') {
          file.deletions += 1;
        }
      }
      file.hunks.push(hunk);
      continue;
    }

    // `diff --git`, `index …`, `new file mode …`, blank separators, etc.
    index += 1;
  }

  return files.filter(
    (file) => file.hunks.length > 0 || file.oldPath !== null || file.newPath !== null,
  );
}

/**
 * Align one parsed hunk into old/new rows.
 *
 * A run of consecutive removals followed by a run of consecutive additions is
 * one change block: removals pair index-wise with additions, and the longer
 * run keeps its leftover rows with an empty opposite cell. Context lines pair
 * the same text on both sides.
 */
export function alignHunk(hunk: DiffHunk): SideBySideRow[] {
  const rows: SideBySideRow[] = [];
  const lines = hunk.lines;
  let index = 0;

  while (index < lines.length) {
    const line = lines[index];
    if (line.kind === 'context') {
      rows.push({
        kind: 'context',
        old: {
          lineNumber: line.oldLine,
          text: line.text,
          kind: 'context',
          noNewline: line.noNewline,
        },
        new: {
          lineNumber: line.newLine,
          text: line.text,
          kind: 'context',
          noNewline: line.noNewline,
        },
      });
      index += 1;
      continue;
    }

    const removes: DiffHunkLine[] = [];
    const adds: DiffHunkLine[] = [];
    while (index < lines.length && lines[index].kind === 'remove') {
      removes.push(lines[index]);
      index += 1;
    }
    while (index < lines.length && lines[index].kind === 'add') {
      adds.push(lines[index]);
      index += 1;
    }
    if (removes.length === 0 && adds.length === 0) {
      // Defensive: a stray non-context, non-change line cannot loop forever.
      index += 1;
      continue;
    }

    const count = Math.max(removes.length, adds.length);
    for (let offset = 0; offset < count; offset += 1) {
      const removed = removes[offset];
      const added = adds[offset];
      const oldSide: SideLine | null = removed
        ? {
            lineNumber: removed.oldLine,
            text: removed.text,
            kind: 'remove',
            noNewline: removed.noNewline,
          }
        : null;
      const newSide: SideLine | null = added
        ? {
            lineNumber: added.newLine,
            text: added.text,
            kind: 'add',
            noNewline: added.noNewline,
          }
        : null;
      rows.push({
        kind: removed && added ? 'change' : removed ? 'remove' : 'add',
        old: oldSide,
        new: newSide,
      });
    }
  }

  return rows;
}

/** Parse and align a unified diff in one call (what the inspector renders). */
export function buildSideBySide(diff: string): SideBySideFile[] {
  return parseUnifiedDiff(diff).map((file) => ({
    oldPath: file.oldPath,
    newPath: file.newPath,
    additions: file.additions,
    deletions: file.deletions,
    hunks: file.hunks.map((hunk) => ({
      header: hunk.header,
      section: hunk.section,
      rows: alignHunk(hunk),
    })),
  }));
}

/** Whether a unified diff carries any visible change. */
export function hasDiffContent(diff: string | null | undefined): boolean {
  return typeof diff === 'string' && diff.trim().length > 0;
}

/** Human label for the file heading of a side-by-side section. */
export function diffFileLabel(file: {
  oldPath: string | null;
  newPath: string | null;
}): string {
  if (file.oldPath === null && file.newPath !== null) {
    return file.newPath;
  }
  if (file.newPath === null && file.oldPath !== null) {
    return file.oldPath;
  }
  return file.newPath ?? file.oldPath ?? 'diff';
}

/** `created` / `deleted` / `modified` badge for a file heading. */
export function diffFileKind(file: {
  oldPath: string | null;
  newPath: string | null;
}): 'created' | 'deleted' | 'modified' {
  if (file.oldPath === null) {
    return 'created';
  }
  if (file.newPath === null) {
    return 'deleted';
  }
  return 'modified';
}
