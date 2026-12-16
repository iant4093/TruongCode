// T104: pure Markdown fence splitter for ```mermaid blocks.
//
// The FileViewer's Markdown preview renders fenced `mermaid` blocks as live
// diagrams while every other block stays on the existing sanitized
// `renderMarkdown` (Shiki code, links, tables, …) pipeline. Splitting the
// Markdown source *before* rendering keeps the Mermaid source out of the HTML
// string entirely: the exact fence text is passed to the React diagram
// component as a string prop (never `dangerouslySetInnerHTML`), and the
// non-Mermaid Markdown still goes through the unchanged marked → DOMPurify
// pipeline.
//
// The scanner follows the CommonMark fenced-code-block rules it needs to be
// safe and predictable:
//  * an opening fence is 3+ backticks or tildes, indented at most 3 spaces;
//    backtick info strings may not contain a backtick;
//  * a closing fence uses the same character, is at least as long and carries
//    only trailing whitespace;
//  * a fence that is never closed extends to EOF (streaming-friendly, exactly
//    like marked); it is returned with `closed: false` and rendered as a
//    Mermaid block, which shows the raw source fallback if Mermaid rejects it;
//  * T112: callers can pass `{ requireClosed: true }` to opt out of that
//    streaming-friendly rule — an unclosed Mermaid fence then stays in the
//    Markdown segment (so marked renders it as an ordinary code block) and
//    only closed fences become diagrams. Assistant prose uses this: a partial
//    streaming answer must never turn into a diagram or an error card;
//  * non-Mermaid fences (including a `mermaid` fence nested inside a longer
//    fence) are skipped as whole code blocks and stay Markdown, so their
//    contents are never split; fences inside blockquotes/lists are left to
//    marked as normal Markdown code;
//  * content lines have up to the opening fence's indentation stripped
//    (CommonMark), keep their internal blank lines and are joined with `\n`;
//    the line ending immediately before the closing fence is not included;
//  * Markdown segments keep their original text (including line endings) so
//    the rest of the preview is byte-for-byte the content the other previews
//    render.
import { normalizeLanguage } from './highlight';

export interface MermaidMarkdownTextSegment {
  kind: 'markdown';
  /** Original Markdown text (may be blank/whitespace only). */
  text: string;
}

export interface MermaidMarkdownDiagramSegment {
  kind: 'mermaid';
  /** Exact Mermaid source inside the fence (`\n`-joined content lines). */
  code: string;
  /** False when the fence runs to EOF without a closing fence. */
  closed: boolean;
}

export type MermaidMarkdownSegment =
  | MermaidMarkdownTextSegment
  | MermaidMarkdownDiagramSegment;

export interface MermaidFenceSplitOptions {
  /**
   * T112: when true, only fully closed Mermaid fences become diagram
   * segments. An unclosed Mermaid fence (plus everything after it) stays in a
   * Markdown segment, which existing callers render as an ordinary fenced
   * code block — the assistant-prose streaming rule. Default `false` keeps
   * the T104 FileViewer behaviour (unclosed → Mermaid run-to-EOF segment).
   */
  requireClosed?: boolean;
}

interface SourceLine {
  /** Line text without its terminator (`\r` is not included). */
  content: string;
  /** Original line terminator (`\n`, `\r\n` or `''` at EOF). */
  eol: string;
  /** Offset of the first character of the line in the source. */
  start: number;
  /** Offset just past the line terminator (or source.length at EOF). */
  end: number;
}

function* iterateLines(source: string): Generator<SourceLine> {
  let index = 0;
  while (index < source.length) {
    const newline = source.indexOf('\n', index);
    if (newline < 0) {
      yield { content: source.slice(index), eol: '', start: index, end: source.length };
      return;
    }
    const crlf = newline > index && source[newline - 1] === '\r';
    const contentEnd = crlf ? newline - 1 : newline;
    yield {
      content: source.slice(index, contentEnd),
      eol: source.slice(contentEnd, newline + 1),
      start: index,
      end: newline + 1,
    };
    index = newline + 1;
  }
}

const OPEN_FENCE_PATTERN = /^( {0,3})(`{3,}|~{3,})(.*)$/;
const CLOSE_FENCE_PATTERN = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;

interface FenceOpen {
  /** Number of leading spaces on the opening fence line (0–3). */
  indent: number;
  /** Fence characters (` ``` ` or `~~~`), at least 3 long. */
  marker: string;
  /** First fence character. */
  char: '`' | '~';
  /** Raw info string after the fence characters. */
  info: string;
}

function parseFenceOpen(line: string): FenceOpen | null {
  const match = OPEN_FENCE_PATTERN.exec(line);
  if (match === null) return null;
  const indent = match[1]?.length ?? 0;
  const marker = match[2] ?? '';
  const info = match[3] ?? '';
  const char = marker[0];
  if (char !== '`' && char !== '~') return null;
  // A backtick fence's info string may not contain a backtick (CommonMark).
  if (char === '`' && info.includes('`')) return null;
  return { indent, marker, char, info };
}

function isClosingFence(line: string, char: '`' | '~', length: number): boolean {
  const match = CLOSE_FENCE_PATTERN.exec(line);
  if (match === null) return false;
  const marker = match[1] ?? '';
  return marker[0] === char && marker.length >= length;
}

/** Strip up to `indent` leading spaces from a fenced-code content line. */
function stripFenceIndent(line: string, indent: number): string {
  if (indent === 0) return line;
  let index = 0;
  while (index < indent && line[index] === ' ') index += 1;
  return line.slice(index);
}

/** Whether an info string names the Mermaid language (`mermaid`, `{.mermaid}`, …). */
export function isMermaidFenceInfo(info: string): boolean {
  return normalizeLanguage(info) === 'mermaid';
}

/**
 * Split Markdown into Markdown segments and Mermaid fence segments.
 *
 * Returns the original source as a single Markdown segment when there is no
 * Mermaid fence, and `[]` for an empty source. Every character of the source
 * that is not part of a Mermaid fence (opening fence line, content, closing
 * fence line) appears verbatim in a Markdown segment.
 *
 * With `{ requireClosed: true }` (T112) an unclosed Mermaid fence is not a
 * diagram: it stays inside the trailing Markdown segment and `hasMermaidFence`
 * reports it accordingly.
 */
export function splitMermaidFences(
  source: string,
  options?: MermaidFenceSplitOptions,
): MermaidMarkdownSegment[] {
  if (source.length === 0) return [];
  const lines = Array.from(iterateLines(source));
  const segments: MermaidMarkdownSegment[] = [];
  let markdownStart = 0;
  let index = 0;
  const requireClosed = options?.requireClosed === true;

  while (index < lines.length) {
    const openingLine = lines[index]!;
    const opening = parseFenceOpen(openingLine.content);
    if (opening === null) {
      index += 1;
      continue;
    }
    let closingIndex = -1;
    for (let probe = index + 1; probe < lines.length; probe += 1) {
      if (isClosingFence(lines[probe]!.content, opening.char, opening.marker.length)) {
        closingIndex = probe;
        break;
      }
    }
    const mermaid = isMermaidFenceInfo(opening.info);

    if (closingIndex < 0) {
      // Unclosed fence: CommonMark/marked run it to EOF. It stays part of the
      // Markdown segment unless it is a Mermaid fence, in which case the rest
      // of the file is the diagram source (raw fallback if it does not parse).
      // T112: `requireClosed` callers keep even a Mermaid fence in Markdown so
      // a partial answer is rendered as a plain code block, never a diagram.
      if (mermaid && !requireClosed) {
        const before = source.slice(markdownStart, openingLine.start);
        if (before.length > 0) segments.push({ kind: 'markdown', text: before });
        const content = lines
          .slice(index + 1)
          .map((line) => stripFenceIndent(line.content, opening.indent))
          .join('\n');
        segments.push({ kind: 'mermaid', code: content, closed: false });
        markdownStart = source.length;
      }
      break;
    }

    if (mermaid) {
      const before = source.slice(markdownStart, openingLine.start);
      if (before.length > 0) segments.push({ kind: 'markdown', text: before });
      const content = lines
        .slice(index + 1, closingIndex)
        .map((line) => stripFenceIndent(line.content, opening.indent))
        .join('\n');
      segments.push({ kind: 'mermaid', code: content, closed: true });
      markdownStart = lines[closingIndex]!.end;
    }
    index = closingIndex + 1;
  }

  const rest = source.slice(markdownStart);
  if (rest.length > 0) segments.push({ kind: 'markdown', text: rest });
  return segments;
}

/** True when `source` contains at least one Mermaid fence (closed or not, per options). */
export function hasMermaidFence(source: string, options?: MermaidFenceSplitOptions): boolean {
  return splitMermaidFences(source, options).some((segment) => segment.kind === 'mermaid');
}
