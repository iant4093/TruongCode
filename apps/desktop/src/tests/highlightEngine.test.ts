import { createHighlighter, createJavaScriptRegexEngine, defaultJavaScriptRegexConstructor } from 'shiki';
import { expect, it, vi } from 'vitest';
import { ensureHighlighter, highlightCode, highlightTokens, pageTokenizer, SHIKI_THEMES } from '../lib/highlight';

const initialize = vi.hoisted(() => vi.fn());
vi.mock('shiki/engine/javascript', async (original) => {
  const engine = await original<typeof import('shiki/engine/javascript')>();
  return {
    ...engine,
    createJavaScriptRegexEngine(options: Parameters<typeof engine.createJavaScriptRegexEngine>[0]) {
      initialize(options);
      return engine.createJavaScriptRegexEngine(options);
    },
  };
});

const source = 'const review = (items: string[]) => items.join(", ");';

// TextMate samples Date.now between tokens. A 500 ms scheduler pause
// merges the rest of a line into one unfinished token. Hold time still
// only while comparing these short, synchronous examples. Module loading,
// regex selection and the production highlighter keep their real clocks.
function compareCompleteTokens(compare: () => void) {
  const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now());
  try {
    compare();
  } finally {
    clock.mockRestore();
  }
}

it('colors the entire first TypeScript line without WebKit Unicode-set compilation', async () => {
  expect(await ensureHighlighter('unbundled')).toBe(false);
  expect(highlightCode(source, 'unbundled')).toBeNull();
  expect(initialize).not.toHaveBeenCalled();
  expect(await ensureHighlighter('ts')).toBe(true);
  // Assert the portable target instead of a wall-clock limit on the test host.
  // With the automatic target WebKit timed out at the first "items" token.
  expect(initialize).toHaveBeenCalledExactlyOnceWith({ regexConstructor: expect.any(Function) });
  const compile: typeof defaultJavaScriptRegexConstructor = initialize.mock.calls[0][0].regexConstructor;
  const identifier = compile('[$_[:alpha:]][$_[:alnum:]]*');
  expect(identifier.unicode).toBe(true);
  expect(identifier.exec('Δelta１２')?.[0]).toBe('Δelta１２');
  for (const pattern of ['(?i:[[:alpha:]])X', '[[:alpha:]&&[^A]]']) {
    expect(compile(pattern).toString()).toBe(defaultJavaScriptRegexConstructor(pattern).toString());
  }
  compareCompleteTokens(() => {
    const cold = highlightCode(source, 'ts');
    expect(cold).toContain('>join</span>');
    expect(cold).toBe(highlightCode(source, 'typescript'));
    const tokens = highlightTokens(source, 'ts')?.[0];
    expect(tokens?.map(t => t.content).join('')).toBe(source);
    expect(tokens?.at(-2)?.content).toBe('", "');
    expect(tokens?.at(-2)?.color).not.toBe(tokens?.at(-3)?.color);
    expect(tokens?.at(-1)?.content).toBe(');');
    expect(cold).toContain('>);</span>');
  });
});

it('matches stock grammar colors, boundaries and styles for Unicode and embedded languages', async () => {
  const examples = {
    ts: 'const こんにちは = (Καλημέρα: string = "🌍") => Καλημέρα.trim();',
    tsx: 'const value = <section aria-hidden={false}>Olá 世界</section>;',
    js: 'function* café(Kelvin = 273.15) { yield Kelvin }',
    jsx: 'const Area = ({title}) => <span className="hit">{title}</span>;',
    html: '<MAIN><SCRIPT>const Δ = [1].filter(Boolean);</SCRIPT><style>li { color: red; }</style></MAIN>',
    md: '# Example\n\n~~~TypeScript\n' + source + '\n~~~',
    python: 'def Área(rows):\n    return [s for s in rows if s.startswith("é")]',
    sql: 'SeLeCt name FrOm items WhErE id >= 1;',
    cpp: 'template<class T> auto last(T x) -> std::optional<T> { return x; }',
    rust: 'fn name(label: &str) -> String { format!("🦀 {label}") }',
  };
  const stock = await createHighlighter({
    engine: createJavaScriptRegexEngine(),
    langs: ['typescript', 'tsx', 'javascript', 'jsx', 'html', 'markdown', 'python', 'sql', 'cpp', 'rust'],
    themes: [...SHIKI_THEMES],
  });
  try {
    expect(await ensureHighlighter()).toBe(true);
    compareCompleteTokens(() => {
      for (const lang of Object.keys(examples) as (keyof typeof examples)[]) {
        const text = examples[lang];
        for (const theme of SHIKI_THEMES) {
          const expected = stock.codeToTokens(text, { lang, theme });
          const actual = pageTokenizer(lang, theme)(text);
          expect(actual?.tokens, lang + ' ' + theme).toEqual(expected.tokens);
          expect(actual?.fg).toBe(expected.fg);
          expect(actual?.bg).toBe(expected.bg);
          if (lang === 'cpp') {
            // Two equally truncated outputs must also fail.
            const line = actual?.tokens[0] ?? [];
            expect(line.map(token => token.content).join('')).toBe(text);
            expect(line.some(token => token.content.trim() === 'return')).toBe(true);
            expect(line.at(-1)?.offset).toBeGreaterThan(text.indexOf('return'));
          }
        }
      }
    });
  } finally {
    stock.dispose();
  }
}, 30_000);
