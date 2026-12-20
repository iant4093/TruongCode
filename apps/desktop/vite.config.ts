import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

// Tauri dev server: the desktop host loads `devUrl` from `src-tauri/tauri.conf.json`.
// Keep the port fixed (strictPort) so the host and the dev server never drift apart.
export default defineConfig({
  plugins: [react(), {
    name: 'packaged-panel-url',
    apply: 'build',
    // Reuse each deferred component's hashed chunk on retry. Rolldown
    // substitutes final hashes in these preliminary file names after render.
    renderChunk(code, chunk, _options, { chunks }) {
      if (!code.includes('__packaged_panel__/')) return;
      return code.replace(/__packaged_panel__\/(\w+)/g, (_, name: string) => {
        const panel = Object.values(chunks).find((item) =>
          item.facadeModuleId?.replaceAll('\\', '/').endsWith('/src/components/' + name + '.tsx') &&
          chunk.dynamicImports.includes(item.fileName));
        if (!panel) return this.error('Missing local panel chunk for ' + name);
        return '/' + panel.fileName;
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
