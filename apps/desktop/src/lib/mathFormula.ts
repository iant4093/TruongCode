import type { TokenizerAndRendererExtension } from 'marked';

export interface Formula {
  source: string;
  tex: string;
  display: boolean;
  fenced?: boolean;
}

const MAX_FORMULA = 2_048;
const MAX_FORMULAS = 32;
const MAX_TEXT = 16_384;

// Trust is also disabled in KaTeX. Refuse definitions, styling, links and
// environment changes before they reach its parser or allocate a token tree.
const commands = /\\(?:html\w*|href|url|includegraphics|class|style|(?:text|page|background)?color\w*|(?:re)?new\w*|provide\w*|def|gdef|edef|xdef|global|let|futurelet|catcode|csname|expandafter|input|include|write|read|special|rule|kern|hspace|vspace)\b/i;

export function safeFormula(tex: string) {
  if (!tex || tex.length > MAX_FORMULA || !tex.trim() || commands.test(tex) ||
      /[\p{Cc}\p{Cs}\p{Bidi_Control}]/u.test(tex.replace(/[\t\n]/g, ''))) return false;
  let depth = 0;
  for (let i = 0; i < tex.length; i++) {
    if (tex[i] === '\\') { i++; continue; }
    if (tex[i] === '{' && ++depth > 32) return false;
    if (tex[i] === '}' && --depth < 0) return false;
  }
  return depth === 0;
}

/** One allowance for the whole Markdown document, including split diagram
 * segments. A document with many unmatched dollar signs is still cheap. */
export function formulaPlan() {
  const entries: Formula[] = [];
  let remaining = MAX_TEXT;
  let scans = 256;
  return {
    entries,
    scan: () => scans-- > 0,
    add(formula: Formula) {
      const { source, tex } = formula;
      if (entries.length >= MAX_FORMULAS || source.length > remaining || !safeFormula(tex)) return null;
      remaining -= source.length;
      return entries.push(formula) - 1;
    },
  };
}

export type FormulaPlan = ReturnType<typeof formulaPlan>;

/** Standalone equations may contain empty lines and list punctuation.
 * Recognize them before Marked splits their paragraphs. */
export function formulaBlock(render: (formula: Formula) => string): TokenizerAndRendererExtension {
  return {
    name: 'localFormulaBlock',
    level: 'block',
    tokenizer(source) {
      const open = source.startsWith('$$\n') ? '$$' : source.startsWith('$\n') ? '$' :
        source.startsWith('\\[\n') ? '\\[' : '';
      if (!open) return;
      const close = open === '\\[' ? '\\]' : open;
      const block = source.slice(0, MAX_FORMULA + open.length + close.length + 1);
      let i = open.length;
      while ((i = block.indexOf('\n' + close, i + 1)) !== -1) {
        const end = i + 1 + close.length;
        if (end < source.length && source[end] !== '\n') continue;
        const tex = block.slice(open.length, i + 1);
        if (!tex.trim() || /\x60|^ {0,3}~{3}/m.test(tex)) return;
        const raw = block.slice(0, end);
        return { type: 'localFormulaBlock', raw, text: raw, tex };
      }
    },
    renderer(token) {
      return render({ source: token.text, tex: token.tex, display: true });
    },
  };
}

/** Run inside Marked's inline lexer so escapes, code, fences and authored
 * links keep their own boundaries. A currency pair must not consume prose. */
export function formulaExtension(
  plan: FormulaPlan,
  render: (formula: Formula) => string,
): TokenizerAndRendererExtension {
  return {
    name: 'localFormula',
    level: 'inline',
    start(source) {
      const index = source.search(/\$|\\(?:\[|\()/);
      return index === -1 ? undefined : index;
    },
    tokenizer(source, tokens) {
      const pair = source.slice(0, 2);
      const open = pair === '$$' || pair === '\\(' || pair === '\\[' ? pair : source[0] === '$' ? '$' : '';
      if (!open || !plan.scan()) return;
      const close = open === '\\(' ? '\\)' : open === '\\[' ? '\\]' : open;
      const display = open === '$$' || open === '\\[' || (open === '$' && pair === '$\n');
      const previous = tokens[tokens.length - 1]?.raw.slice(-1) ?? '';
      if (open.startsWith('$') && (previous === '$' || source[open.length] === '$')) return;
      if (open === '$' && !display && (/\w/.test(previous) || /\s/.test(source[1] ?? ''))) return;
      for (let i = open.length; i < source.length && i <= MAX_FORMULA + open.length; i++) {
        if (source.startsWith(close, i)) {
          const end = i + close.length;
          const tex = source.slice(open.length, i);
          if (!tex.trim() || (open === '$' && !display &&
            (/\s$/.test(tex) || /[\w$]/.test(source[end] ?? '') ||
              /^[\d.,\s]+$|^[A-Z_][A-Z_0-9]+$/.test(tex)))) return;
          return { type: 'localFormula', raw: source.slice(0, end), tex, display };
        }
        if (source[i] === '\\') i++;
        else if (source[i] === '\x60' || (!display && source[i] === '\n')) return;
      }
    },
    renderer(token) {
      return render({ source: token.raw, tex: token.tex, display: token.display });
    },
  };
}
