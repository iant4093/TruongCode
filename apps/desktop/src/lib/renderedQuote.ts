import { Marked, type Token } from 'marked';
import { capQuoteText, MAX_QUOTE_CHARS, normalizeQuoteText } from './messageQuotes';
import { mayContainSessionId } from './sessionMentions';

// A transcript selection contains rendered words. The saved source still
// owns the proof, including formatting and destinations that were not
// selected. Only compare plain inline prose, never generate HTML or follow
// a link. Unknown elements invalidate the entire candidate paragraph.
const MAX_INPUT = 16 * 1024;
const MAX_PARAGRAPH = 4096;

export function containsRenderedQuote(source: string, selection: string): boolean {
  if (!selection || selection.length > 2 * MAX_QUOTE_CHARS || source.length > MAX_INPUT ||
      !/[*_~\x60\[\\]/.test(source)) return false;
  let remaining = 2048;
  function inline(tokens: Token[], depth: number): string | undefined {
    if (depth > 12) return;
    let words = '';
    for (const token of tokens) {
      if (--remaining < 0) return;
      switch (token.type) {
        case 'text':
        case 'escape':
        case 'codespan':
          words += token.text.replace(/\n/g, ' ');
          break;
        case 'br':
          words += '\n';
          break;
        case 'strong':
        case 'em':
        case 'del':
        case 'link': {
          // Only explicit labels. Autolinks and images cannot supply text.
          if (token.type === 'link' && !token.raw.startsWith('[')) return;
          const inner = token.tokens && inline(token.tokens, depth + 1);
          if (!inner) return;
          words += inner;
          break;
        }
        default: return;
      }
    }
    return words;
  }

  try {
    const blocks = new Marked({ gfm: true, breaks: false }).lexer(source);
    for (const block of blocks) {
      if (remaining < 0) return false;
      // Session chips, formulas and entities can have different visible
      // labels. Never join across blocks or infer text from a code fence.
      if (block.type !== 'paragraph' || !block.tokens || block.text.length > MAX_PARAGRAPH ||
          /[<>$]|\\(?:\[|\()|@session:|&(?:#[\da-fx]+|[a-z][\da-z]*);/i.test(block.text) ||
          mayContainSessionId(block.text)) continue;
      const paragraph = inline(block.tokens, 0);
      if (!paragraph) continue;
      const visible = normalizeQuoteText(paragraph);
      if (visible.includes(selection) || capQuoteText(visible) === selection) return true;
    }
  } catch {
    // Invalid or pathological input has no independently verifiable match.
  }
  return false;
}
