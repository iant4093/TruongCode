// Large prompt handling must preserve the original string. Never split a
// possible session reference at a point that would turn it into a button.
const LARGE_PROMPT = 16_384;
const PREVIEW_LIMIT = 4096;
const CHUNK_LINES = 32;
const MAX_CHUNKS = 512;

export function oversizedPrompt(text: string): boolean {
  return text.length > LARGE_PROMPT;
}

export function promptPreview(text: string): string {
  if (!oversizedPrompt(text)) return text;
  let end = PREVIEW_LIMIT;
  // Scan only the prefix. A line-ending search on the entire string also
  // scans a multi-megabyte single line when there is no break.
  const head = text.slice(0, end);
  const breaks = /\r\n?|\n/g;
  for (let i = 0; i < 12; i++) {
    const match = breaks.exec(head);
    if (!match) break;
    if (i === 11) end = match.index;
  }
  if (end === PREVIEW_LIMIT) {
    if (/[\uD800-\uDBFF\r]/.test(text.charAt(end - 1))) end--;
    const token = head.lastIndexOf('@session:', end);
    if (token >= end - 45) end = token;
  }
  return head.slice(0, end);
}

export interface PromptChunk {
  offset: number;
  lines: number;
  text: string;
}

// Use real line boundaries for layout containment. Inline soft wraps must
// not introduce line breaks into selected text, and CRLF stays together.
export function promptChunks(text: string): PromptChunk[] | null {
  if (!oversizedPrompt(text) || text.includes('@session:')) return null;
  const minSize = Math.ceil(text.length / MAX_CHUNKS);
  const chunks: PromptChunk[] = [];
  let offset = 0;
  let lines = 0;
  const breaks = /\r\n?|\n/g;
  while (breaks.exec(text)) {
    lines++;
    const end = breaks.lastIndex;
    if (end - offset < minSize || (lines < CHUNK_LINES && end - offset < PREVIEW_LIMIT)) continue;
    chunks.push({ offset, lines, text: text.slice(offset, end) });
    offset = end;
    lines = 0;
  }
  if (offset < text.length) {
    const extra = /[\r\n]/.test(text.charAt(text.length - 1)) ? 0 : 1;
    chunks.push({ offset, lines: lines + extra, text: text.slice(offset) });
  }
  return chunks.length > 1 ? chunks : null;
}
