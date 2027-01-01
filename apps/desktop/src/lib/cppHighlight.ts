/** Let the WebView paint and process input between short batches of grammar
 * compilation. Only a request for the C++ bundle loads these static hints.
 * No document text is scanned and the tokenizer keeps its normal deadline. */
export async function prepareCppPatterns(compile: (pattern: string) => void): Promise<void> {
  if (typeof MessageChannel === 'undefined') return;
  try {
    const { default: patterns } = await import('virtual:truongcode-cpp-patterns');
    const { port1, port2 } = new MessageChannel();
    try {
      let deadline = performance.now() + 7;
      for (const pattern of patterns) {
        if (performance.now() >= deadline) {
          await new Promise<void>((resolve) => {
            port1.onmessage = () => resolve();
            port2.postMessage(null);
          });
          deadline = performance.now() + 7;
        }
        compile(pattern);
      }
    } finally {
      port1.close();
      port2.close();
    }
  } catch {
    // Missing hints or an unsupported pattern must not disable the grammar.
    // Shiki will request whatever it needs for the actual document.
  }
}
