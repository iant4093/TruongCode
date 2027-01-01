import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

// Converting the pinned C++ grammar's patterns on the first line can
// stall a WebView. Collect the expensive patterns when packaging. The
// app compiles the strings for its own JavaScript engine.
const cppPatterns = 'virtual:truongcode-cpp-patterns';
async function collectCppPatterns() {
  const [{ createHighlighterCore }, { createJavaScriptRegexEngine }, grammar, theme] =
    await Promise.all([
      import('shiki/core'), import('shiki/engine/javascript'),
      import('@shikijs/langs/cpp'), import('@shikijs/themes/houston'),
    ]);
  const cache = new Map<string, RegExp | Error>();
  const highlighter = await createHighlighterCore({
    engine: createJavaScriptRegexEngine({ cache }), langs: [grammar.default], themes: [theme.default],
  });
  try {
    const samples = [
      'template<typename T> auto first(T p) -> std::optional<T> { return p; }',
      '#include <vector>\nint main() { std::vector<int> nums{0,1}; return nums.front(); }',
    ];
    for (const sample of samples) {
      highlighter.codeToTokens(sample, { lang: 'cpp', theme: 'houston', tokenizeTimeLimit: 0 });
    }
    // Bound the optional hints even if a later grammar grows.
    const patterns: string[] = [];
    let remaining = 256 * 1024;
    for (const [pattern, regex] of cache) {
      if (pattern.length <= 100 || regex instanceof Error || pattern.length > remaining) continue;
      patterns.push(pattern);
      remaining -= pattern.length;
      if (patterns.length === 192) break;
    }
    return 'export default ' + JSON.stringify(patterns);
  } finally {
    highlighter.dispose();
  }
}

// Tauri dev server: the desktop host loads `devUrl` from `src-tauri/tauri.conf.json`.
// Keep the port fixed (strictPort) so the host and the dev server never drift apart.
export default defineConfig({
  plugins: [react(), {
    name: 'cpp-patterns',
    resolveId: (id) => id === cppPatterns ? '\0' + cppPatterns : undefined,
    load: (id) => id === '\0' + cppPatterns ? collectCppPatterns() : undefined,
  }, {
    name: 'packaged-panel-url',
    apply: 'build',
    // Retry only existing, statically imported assets. Rolldown substitutes
    // final hashes in these preliminary file names after render.
    renderChunk(code, chunk, _options, { chunks }) {
      if (!code.includes('__packaged_')) return;
      return code.replace(/__packaged_(panel|theme)__\/([\w-]+)/g, (_, kind: string, name: string) => {
        const suffix = kind === 'theme'
          ? '/node_modules/@shikijs/themes/dist/' + name + '.mjs'
          : '/src/components/' + name + '.tsx';
        const asset = Object.values(chunks).find((item) =>
          item.facadeModuleId?.replaceAll('\\', '/').endsWith(suffix) &&
          chunk.dynamicImports.includes(item.fileName));
        if (!asset) return this.error('Missing local ' + kind + ' chunk for ' + name);
        return '/' + asset.fileName;
      });
    },
  }],
  // Reuse the shared README/in-app app icon from the repository root instead
  // of duplicating the PNG under apps/desktop.
  publicDir: '../../public',
  clearScreen: false,
  envPrefix: ['VITE_', 'TAURI_ENV_'],
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      // Rust sources are watched by the Tauri CLI, not by Vite.
      ignored: ['**/src-tauri/**'],
    },
  },
  build: {
    target: 'es2022',
    outDir: 'dist',
    emptyOutDir: true,
  },
  test: {
    include: ['src/**/*.test.ts'],
    environment: 'node',
    restoreMocks: true,
  },
});
