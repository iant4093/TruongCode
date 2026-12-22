import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

// Tauri dev server: the desktop host loads `devUrl` from `src-tauri/tauri.conf.json`.
// Keep the port fixed (strictPort) so the host and the dev server never drift apart.
export default defineConfig({
  plugins: [react(), {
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
