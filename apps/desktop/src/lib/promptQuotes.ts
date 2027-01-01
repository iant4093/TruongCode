import {
  MAX_FILE_CONTEXT_CHARS, MAX_QUOTE_CHARS, MAX_QUOTE_COMMENT_CHARS, MAX_QUOTE_DETAIL_CHARS,
  MAX_QUOTES, QUOTE_CONTEXT_HEADER, formatQuoteBlock, quoteRoleLabel, quoteSourceName, type QuoteRole,
} from './messageQuotes';

const header = QUOTE_CONTEXT_HEADER + '\n';
const roles: QuoteRole[] = [
  'user', 'assistant', 'file', 'file-comment', 'terminal', 'review', 'review-comment', 'browser',
];
// A Unicode scalar takes at most two UTF-16 units. Each newline may
// introduce another "> " prefix. Never scan the unbounded prompt body.
const blockBudget = MAX_FILE_CONTEXT_CHARS * 4 + MAX_QUOTE_DETAIL_CHARS * 2 + 32;
const betweenBudget = MAX_QUOTE_COMMENT_CHARS * 2 + 4;
const prefixBudget = header.length + MAX_QUOTES * (blockBudget + betweenBudget);

export type PromptPart = { kind: 'plain' | 'gap' | 'quote' | 'excerpt'; text: string };

function canonical(block: string) {
  const end = block.indexOf('] ');
  if (end < 3 || end > 32 + MAX_QUOTE_DETAIL_CHARS * 2) return false;
  const label = block.slice(3, end);
  const role = roles.find(role => label === quoteRoleLabel(role) || label.startsWith(quoteRoleLabel(role) + ' · '));
  if (!role) return false;
  const detail = label.slice(quoteRoleLabel(role).length + 3);
  if (label !== quoteSourceName(role, detail)) return false;
  const lines = block.slice(end + 2).split('\n');
  for (let i = 1; i < lines.length; i++) {
    const line = lines[i]!;
    if (line !== '>' && !line.startsWith('> ')) return false;
    lines[i] = line.slice(2);
  }
  const passage = lines.join('\n');
  const limit = role === 'file' || role === 'file-comment' ? MAX_FILE_CONTEXT_CHARS : MAX_QUOTE_CHARS;
  // Assistant passages can include selected code. Both layouts share
  // the same line prefixes, label and length limit.
  return passage.length <= 2 * limit && Array.from(passage).length <= limit &&
    formatQuoteBlock(role, passage, detail, role === 'assistant' ? 'code' : undefined) === block;
}

function excerpt(block: string): PromptPart {
  // Keep at most three lines. End an unusually long line on a complete
  // grapheme, even for emoji or a long combining sequence.
  const third = block.split('\n', 3).join('\n');
  if (third.length <= 160) return { kind: third === block ? 'quote' : 'excerpt', text: third };
  if (typeof Intl.Segmenter !== 'function') return { kind: 'excerpt', text: third.slice(0, third.indexOf('] ') + 1) };
  let end = 0;
  for (const part of new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(third)) {
    if (part.index > 160) break;
    end = part.index;
  }
  return { kind: 'excerpt', text: third.slice(0, end) };
}

/** A presentation hint only. Typed Markdown can be identical to a composed
 * quote. Never infer who wrote a passage, identify a comment, follow a path
 * or derive an action from the label. Preserve every plain span in order. */
function quotedPromptParts(text: string): PromptPart[] | null {
  if (!text.startsWith(header + '> [')) return null;
  const prefix = text.slice(0, prefixBudget);
  const result: PromptPart[] = [{ kind: 'plain', text: header }];
  let start = header.length;
  let last = start;
  function prose(until: number, another: boolean) {
    if (last >= until) return;
    // Preserve structural separators too. Compact the two empty rows in
    // CSS without touching line breaks inside anyone's actual words.
    result.push({ kind: 'gap', text: text.slice(last, last + 2) });
    const from = last + 2;
    const end = another && until - from >= 2 ? until - 2 : until;
    if (end > from) result.push({ kind: 'plain', text: text.slice(from, end) });
    if (end < until) result.push({ kind: 'gap', text: text.slice(end, until) });
  }
  for (let i = 0; i < MAX_QUOTES; i++) {
    const blank = prefix.indexOf('\n\n', start);
    if (blank < 0 && prefix.length !== text.length) return null;
    const end = blank < 0 ? prefix.length : blank;
    const block = prefix.slice(start, end);
    if (block.length > blockBudget || !canonical(block)) break;
    prose(start, true);
    result.push({ kind: 'quote', text: block });
    last = end;
    const separator = prefix.indexOf('\n\n> [', end);
    if (separator < 0 || separator + 2 - end > betweenBudget) break;
    start = separator + 2;
  }
  if (last === header.length) return null;
  prose(text.length, false);
  return result;
}

export function promptQuotePreview(text: string): PromptPart[] | null {
  const parts = quotedPromptParts(text)?.map(part => part.kind === 'quote' ? excerpt(part.text) : part);
  return parts?.some(part => part.kind === 'excerpt') ? parts : null;
}

/** Use unmarked words for the message picker's initial excerpt. Keep the
 * full label for literal searches, including matches inside the quote.
 * Unlike the bubble, even a single quoted line can fill the entire row. */
export function quotedPromptProse(text: string): string | undefined {
  const parts = quotedPromptParts(text);
  if (!parts) return undefined;
  let prose = '';
  for (const part of parts.slice(1)) {
    if (part.kind !== 'plain') continue;
    let separator = prose ? ' … ' : '… ';
    for (const word of part.text.matchAll(/\S+/gu)) {
      // Keep a little more than findSnippet's 52-unit display window so
      // it can align at a grapheme boundary when the row becomes visible.
      prose += separator + word[0].slice(0, 96);
      if (prose.length >= 96) return prose.slice(0, 96).replace(/[\uD800-\uDBFF]$/, '');
      separator = ' ';
    }
  }
  return prose || undefined;
}
